//! 창이 쥐는 Git 상태: 보이는 폴더의 저장소 읽기 결과, 파일 목록 표시 조회표, 실행 시점 판정(`Gate`), 작업 스레드 창구.
use std::collections::HashMap;
use std::sync::mpsc::TryRecvError;
use std::sync::{LazyLock, Mutex};
use std::time::Instant;

use paddock_core::file_marks::FileMarks;
use paddock_core::file_tree::{child_path, hidden_names};
use paddock_core::git_args;
use paddock_core::git_log::Commit;
use paddock_core::git_paths::{GitTarget, target_of};
use paddock_core::git_status::{Change, Section};
use paddock_core::git_sync::{PushPlan, is_fetch_due, push_plan};
use paddock_core::work_model::{folder_identity, folder_key, is_inside};

use super::gate::{Gate, Trigger};
use super::service::{Event, FailedJob, GitService, Job, STOPPED_NOTICE, WriteKind};
use super::status::{Refs, RepoError, RepoStatus};
use crate::settings::Settings;

/// 보이는 폴더의 저장소 읽기 상태.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Repo {
    /// 아직 읽지 않았거나 읽는 중이다.
    Reading,
    /// 폴더가 어느 저장소에도 속하지 않는다.
    NoRepository,
    /// git을 실행할 수 없거나 읽기가 실패했다. 값은 사용자에게 보일 문장이다.
    Unavailable(String),
    Ready(RepoStatus),
}

/// 쓰기 일의 결과 한 건. 창이 꺼내 가며 화면에 반영한다.
#[derive(Debug, PartialEq, Eq)]
pub struct WriteResult {
    pub kind: WriteKind,
    pub result: Result<(), String>,
}

/// 저장소 루트마다 마지막 fetch(자동·수동)를 시작한 때. 앱 안의 모든 창이 함께 써서, 같은 저장소를 보는 창이 여럿이어도
/// 자동 fetch는 앱 전체에서 3분에 한 번만 돈다.
static LAST_FETCH: LazyLock<Mutex<HashMap<String, Instant>>> = LazyLock::new(|| Mutex::new(HashMap::new()));

fn last_fetch_of(root: &str) -> Option<Instant> {
    LAST_FETCH.lock().ok().and_then(|map| map.get(root).copied())
}

fn note_fetch(
    root: &str,
    now: Instant,
) {
    if let Ok(mut map) = LAST_FETCH.lock() {
        map.insert(root.to_string(), now);
    }
}

/// Git 상태.
pub struct GitState {
    /// 첫 폴더를 볼 때 시작한다. 폴더가 한 번도 보이지 않은 실행에는 스레드를 만들지 않는다.
    service: Option<GitService>,
    /// 원격 일(fetch·pull·push) 전용 작업 스레드. 느린 네트워크가 status·diff·커밋을 줄 세우지 않게 따로 돈다. 첫 원격 일 때 시작한다.
    network: Option<GitService>,
    folder: Option<String>,
    gate: Gate,
    repo: Repo,
    marks: FileMarks,
    /// status 결과가 바뀔 때마다 오르는 번호. 열려 있는 비교 탭이 낡았는지 가르는 데 쓴다.
    generation: u64,
    /// 이 폴더를 본 뒤 status를 띄운 횟수(자동 점검 진단).
    n_status_runs: usize,
    /// 작업 스레드에 보내고 결과를 기다리는 쓰기 일(보낸 차례). 작업 스레드가 오류로 멈추면 이 일들을 실패로 돌려준다.
    writes_in_flight: Vec<WriteKind>,
    /// 커밋이 진행 중이다(훅·서명을 기다리는 동안 단추에 진행 표시를 하고 다시 누르지 못하게 한다).
    committing: bool,
    /// 변경을 감시하는 폴더. 저장소를 알면 그 루트이고, 아직 저장소가 아니면 보이는 폴더 자신이다(나중에 `git init`이 되면 `.git/HEAD` 사건으로 알아챈다).
    watching: Option<String>,
    written: Vec<WriteResult>,
    diffs: Vec<(String, Result<String, String>)>,
    // -- 가지·원격·stash·이력 --
    /// 마지막으로 읽은 가지·원격·stash 수·최근 커밋. 저장소가 바뀌면 비운다.
    refs: Option<Refs>,
    /// `refs`를 읽게 한 때의 저장소 표지(루트·가지·커밋·추적 가지·앞섬·뒤처짐). status가 이 표지를 바꿀 때만 다시 읽는다.
    refs_basis: Option<String>,
    /// 자동 fetch 설정(`git.autofetch`, 기본 켬). 폴더가 바뀔 때와 새로 고침 때 설정 파일에서 다시 읽는다.
    auto_fetch: bool,
}

impl Default for GitState {
    fn default() -> Self {
        Self {
            service: None,
            network: None,
            folder: None,
            gate: Gate::new(false),
            repo: Repo::Reading,
            marks: FileMarks::default(),
            generation: 0,
            n_status_runs: 0,
            writes_in_flight: Vec::new(),
            committing: false,
            watching: None,
            written: Vec::new(),
            diffs: Vec::new(),
            refs: None,
            refs_basis: None,
            auto_fetch: true,
        }
    }
}

/// `refs`를 다시 읽을지 가르는 저장소 표지. HEAD·가지·추적 상태가 그대로면 가지 목록·이력도 그대로라고 본다.
fn refs_basis(repo: &RepoStatus) -> String {
    let status = &repo.status;
    format!(
        "{}\u{1f}{:?}\u{1f}{:?}\u{1f}{:?}\u{1f}{}\u{1f}{}",
        repo.root, status.branch, status.oid, status.upstream, status.n_ahead, status.n_behind
    )
}

impl GitState {
    pub fn repo(&self) -> &Repo {
        &self.repo
    }

    /// 파일 목록 행에 붙일 표시 조회표. 저장소를 읽기 전이나 저장소가 아니면 비어 있다.
    pub fn marks(&self) -> &FileMarks {
        &self.marks
    }

    pub fn folder(&self) -> Option<&str> {
        self.folder.as_deref()
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }

    pub fn n_status_runs(&self) -> usize {
        self.n_status_runs
    }

    /// 읽은 저장소. 없으면 None이다.
    pub fn ready(&self) -> Option<&RepoStatus> {
        match &self.repo {
            Repo::Ready(status) => Some(status),
            _ => None,
        }
    }

    /// 보기 줄 배지에 보일 변경 수.
    pub fn n_changes(&self) -> usize {
        self.ready().map_or(0, |repo| repo.status.n_changes())
    }

    /// 브랜치 단추에 보일 이름.
    pub fn branch_label(&self) -> Option<String> {
        self.ready().and_then(|repo| repo.status.head_label())
    }

    /// 폴더가 WSL 배포판 안인지.
    pub fn is_wsl(&self) -> bool {
        self.folder.as_deref().is_some_and(|folder| matches!(target_of(&folder_key(folder)), GitTarget::Wsl { .. }))
    }

    /// 보이는 폴더를 정한다. 폴더가 바뀌면 이전 폴더의 저장소 상태를 버리고 새 폴더를 한 번 읽을 준비를 한다.
    pub fn show(
        &mut self,
        folder: Option<&str>,
        now: Instant,
    ) {
        // 이미 읽은 저장소 안의 다른 폴더로 옮긴 것이면 루트·표시·게이트·감시를 그대로 둔다(`cd` 때마다 다시 읽지 않는다).
        let inside_known_repo = self.ready().zip(folder).is_some_and(|(repo, folder)| is_inside(&repo.root, folder));
        if inside_known_repo {
            self.folder = folder.map(str::to_string);
        } else if folder != self.folder.as_deref() {
            self.folder = folder.map(str::to_string);
            self.repo = Repo::Reading;
            self.marks = FileMarks::default();
            self.generation += 1;
            self.n_status_runs = 0;
            self.gate = Gate::new(self.is_wsl());
            self.refs = None;
            self.refs_basis = None;
            self.auto_fetch = Settings::load().git_autofetch();
            if self.watching.take().is_some() {
                self.send(Job::Watch { root: None, hidden: Default::default() });
            }
            if self.folder.is_some() {
                self.gate.request(Trigger::Shown, now);
            }
        }
    }

    /// 사건을 알린다. 폴더가 없으면 무시한다.
    pub fn note(
        &mut self,
        trigger: Trigger,
        now: Instant,
    ) {
        if self.folder.is_some() {
            self.gate.request(trigger, now);
        }
    }

    /// `cwd`(터미널의 현재 폴더)가 보이는 폴더 안인지. 터미널 출력 사건을 이 폴더의 것으로 셀지 정하는 데 쓴다.
    pub fn covers(
        &self,
        cwd: &str,
    ) -> bool {
        let base = self.ready().map(|repo| repo.root.as_str()).or(self.folder.as_deref());
        base.is_some_and(|base| is_inside(base, cwd))
    }

    fn send(
        &mut self,
        job: Job,
    ) {
        self.service.get_or_insert_with(GitService::start).send(job);
    }

    /// 도착한 결과를 반영하고 실행할 때가 되었으면 status를 띄운다. 화면에 보이는 것이 바뀌었으면 true다.
    pub fn tick(
        &mut self,
        now: Instant,
    ) -> bool {
        let mut changed = false;
        let mut drained = false;
        while !drained && let Some(service) = self.service.as_ref() {
            match service.try_recv() {
                Ok(event) => changed |= self.apply(event, now),
                Err(TryRecvError::Empty) => drained = true,
                // 작업 스레드가 사라졌다(오류로 멈췄거나 만들지 못함): 기다리던 일을 모두 실패로 돌려주고 다음 일에서 새로 시작한다.
                Err(TryRecvError::Disconnected) => {
                    self.service = None;
                    changed |= self.fail_all(now);
                    drained = true;
                }
            }
        }
        // 원격 일 스레드도 같은 방식으로 비운다. 사라졌으면 기다리던 원격 일만 실패로 돌려준다.
        let mut drained = false;
        while !drained && let Some(network) = self.network.as_ref() {
            match network.try_recv() {
                Ok(event) => changed |= self.apply(event, now),
                Err(TryRecvError::Empty) => drained = true,
                Err(TryRecvError::Disconnected) => {
                    self.network = None;
                    crate::app_log::event("git: the network worker stopped unexpectedly");
                    changed |= self.fail_writes(true, now);
                    drained = true;
                }
            }
        }
        if let Some(folder) = self.folder.clone()
            && self.gate.is_due(now)
        {
            self.gate.started(now);
            self.n_status_runs += 1;
            let root = self.ready().map(|repo| repo.root.clone());
            self.send(Job::Status { folder, root });
        }
        // 원격이 있으면 3분마다 저절로 fetch한다. 다른 원격 일이 진행 중이면 기다리고, 같은 저장소를 다른 창이 이미 fetch했으면 그 시각을 따른다.
        if let Some(root) = self.ready().map(|repo| repo.root.clone())
            && is_fetch_due(self.auto_fetch, self.has_remote(), self.is_network_busy(), last_fetch_of(&root), now)
        {
            note_fetch(&root, now);
            // 인자는 작업 스레드가 사용자 SSH 설정을 본 뒤 정한다(`status::auto_fetch`).
            self.write(WriteKind::AutoFetch, Vec::new());
        }
        changed
    }

    fn apply(
        &mut self,
        event: Event,
        now: Instant,
    ) -> bool {
        let mut changed = false;
        match event {
            Event::Status { folder, result }
                if Some(&folder) == self.folder.as_ref()
                    || self.ready().is_some_and(|repo| is_inside(&repo.root, &folder)) =>
            {
                self.gate.finished();
                let next = match result {
                    Ok(status) => Repo::Ready(status),
                    Err(RepoError::NotRepository) => Repo::NoRepository,
                    Err(RepoError::GitMissing(message)) | Err(RepoError::Failed(message)) => Repo::Unavailable(message),
                };
                if next != self.repo {
                    // 실패는 종류만 기록한다(경로·메시지는 남기지 않는다).
                    match &next {
                        Repo::NoRepository => crate::app_log::event("git: status skipped (not a repository)"),
                        Repo::Unavailable(_) => crate::app_log::event("git: status failed (git unavailable or error)"),
                        Repo::Reading | Repo::Ready(_) => {}
                    }
                    self.marks = match &next {
                        Repo::Ready(status) => FileMarks::new(&status.root, &status.status.changes),
                        _ => FileMarks::default(),
                    };
                    self.generation += 1;
                    self.repo = next;
                    changed = true;
                }
                self.sync_watch();
                // HEAD·가지·추적 상태가 바뀌었으면(쓰기 뒤에는 늘) 가지·원격·stash·이력을 다시 읽는다.
                let basis = self.ready().map(refs_basis);
                if basis.is_some() && basis != self.refs_basis {
                    self.refs_basis = basis;
                    self.refresh_refs();
                }
            }
            Event::Status { .. } => {}
            Event::Refs { root, result } if self.ready().is_some_and(|repo| repo.root == root) => match result {
                Ok(refs) => {
                    changed = self.refs.as_ref() != Some(&refs);
                    self.refs = Some(refs);
                }
                Err(_) => crate::app_log::event("git: reading branches and history failed"),
            },
            Event::Refs { .. } => {}
            Event::FsChanged => self.gate.request(Trigger::Change, now),
            Event::Written { kind, result } => {
                if let Some(at) = self.writes_in_flight.iter().position(|pending| *pending == kind) {
                    self.writes_in_flight.remove(at);
                }
                if kind == WriteKind::Commit {
                    self.committing = false;
                }
                // stash는 HEAD·가지를 바꾸지 않아 status 표지로 알 수 없다: 다음 status 끝에 가지·stash·이력을 다시 읽는다.
                // 그 밖의 쓰기(커밋·전환·fetch·pull·push)는 HEAD·가지·앞섬·뒤처짐이 바뀌어 status 표지가 알아챈다.
                if matches!(kind, WriteKind::StashPush | WriteKind::StashPop) {
                    self.refs_basis = None;
                }
                self.gate.request(Trigger::Written, now);
                self.written.push(WriteResult { kind, result });
                changed = true;
            }
            Event::Diff { key, result } => {
                self.diffs.push((key, result));
                changed = true;
            }
            // 오류로 멈춘 일은 같은 일의 실패 결과로 바꿔 반영한다: 읽기 게이트·진행 중 쓰기·커밋 진행 표시가 풀린다.
            Event::Failed(FailedJob::Status { folder }) => {
                let result = Err(RepoError::Failed(STOPPED_NOTICE.to_string()));
                changed = self.apply(Event::Status { folder, result }, now);
            }
            Event::Failed(FailedJob::Write { kind }) => {
                let result = Err(STOPPED_NOTICE.to_string());
                changed = self.apply(Event::Written { kind, result }, now);
            }
            Event::Failed(FailedJob::Diff { key }) => {
                let result = Err(STOPPED_NOTICE.to_string());
                changed = self.apply(Event::Diff { key, result }, now);
            }
            Event::Failed(FailedJob::Refs { .. }) => {
                crate::app_log::event("git: reading branches and history stopped unexpectedly");
            }
            Event::Failed(FailedJob::Watch) => {
                // 다음 읽기 끝에 감시를 다시 건다.
                crate::app_log::event("git: watching the repository stopped unexpectedly");
                self.watching = None;
            }
        }
        changed
    }

    /// 작업 스레드가 사라졌을 때 기다리던 일을 실패로 돌려준다: 읽기는 `Unavailable`, 진행 중 쓰기는 실패 결과가 된다. 바뀐 것이 있으면 true다.
    fn fail_all(
        &mut self,
        now: Instant,
    ) -> bool {
        let mut changed = false;
        crate::app_log::event("git: the worker stopped unexpectedly");
        self.watching = None;
        if let Some(folder) = self.folder.clone() {
            changed |= self.apply(Event::Failed(FailedJob::Status { folder }), now);
        }
        changed |= self.fail_writes(false, now);
        changed
    }

    /// 한 작업 스레드가 사라졌을 때 그 스레드에 보낸 쓰기 일을 실패로 돌려준다: `network`가 참이면 원격 일, 거짓이면 나머지다.
    fn fail_writes(
        &mut self,
        network: bool,
        now: Instant,
    ) -> bool {
        let mut changed = false;
        let (lost, kept): (Vec<WriteKind>, Vec<WriteKind>) =
            std::mem::take(&mut self.writes_in_flight).into_iter().partition(|kind| kind.is_network() == network);
        self.writes_in_flight = kept;
        for kind in lost {
            let result = Err(STOPPED_NOTICE.to_string());
            changed |= self.apply(Event::Written { kind, result }, now);
        }
        changed
    }

    /// 네이티브 폴더의 감시 대상을 맞춘다: 저장소를 읽었으면 그 루트, 저장소가 아니면 보이는 폴더. 같은 대상이면 아무것도 하지 않는다.
    fn sync_watch(&mut self) {
        let target = match &self.repo {
            Repo::Ready(repo) => Some(repo.root.clone()),
            Repo::NoRepository | Repo::Unavailable(_) => self.folder.clone(),
            Repo::Reading => None,
        };
        // 작업 스레드가 사라진 동안(service가 None)은 감시를 걸지 않는다: 감시 일을 보내면 스레드가 곧바로 새로 시작된다. 다음 읽기가 시작하고 그 끝에서 건다.
        if self.service.is_some() && !self.is_wsl() && target.is_some() && target != self.watching {
            let hidden = hidden_names(Settings::load().values());
            self.watching = target.clone();
            self.send(Job::Watch { root: target, hidden });
        }
    }

    /// 쓰기 결과 하나를 꺼낸다.
    pub fn take_written(&mut self) -> Option<WriteResult> {
        (!self.written.is_empty()).then(|| self.written.remove(0))
    }

    /// 커밋이 진행 중이다.
    pub fn is_committing(&self) -> bool {
        self.committing
    }

    /// 쓰기가 진행 중이다(단추를 겹쳐 누르지 못하게 한다).
    pub fn is_writing(&self) -> bool {
        !self.writes_in_flight.is_empty()
    }

    /// 끝난 diff 읽기 하나를 꺼낸다.
    pub fn take_diff(&mut self) -> Option<(String, Result<String, String>)> {
        (!self.diffs.is_empty()).then(|| self.diffs.remove(0))
    }

    fn write(
        &mut self,
        kind: WriteKind,
        args: Vec<String>,
    ) {
        if let Some(root) = self.ready().map(|repo| repo.root.clone()) {
            self.writes_in_flight.push(kind);
            let job = Job::Write { kind, root, args };
            if kind.is_network() {
                self.network.get_or_insert_with(GitService::start).send(job);
            } else {
                self.send(job);
            }
        }
    }

    /// 작업 폴더를 통째로 바꾸는 일(가지 전환·새 가지·stash 넣기·꺼내기·pull)이 진행 중이다. 겹쳐 실행하면 서로의 결과를 덮으므로 하나씩만 한다.
    pub fn is_switching(&self) -> bool {
        self.writes_in_flight.iter().any(|kind| {
            matches!(
                kind,
                WriteKind::Checkout
                    | WriteKind::CreateBranch
                    | WriteKind::StashPush
                    | WriteKind::StashPop
                    | WriteKind::Pull
            )
        })
    }

    /// 작업 폴더를 바꾸는 일을 시작할 수 있는지. 안 되면 사용자에게 보일 이유다.
    fn switch_ready(&self) -> Result<(), String> {
        if self.is_switching() {
            Err("Another branch switch, stash or pull is still running.".to_string())
        } else {
            Ok(())
        }
    }

    fn has_commit(&self) -> bool {
        self.ready().is_some_and(|repo| repo.status.oid.is_some())
    }

    pub fn stage(
        &mut self,
        path: &str,
    ) {
        self.write(WriteKind::Stage, git_args::stage(&[path.to_string()]));
    }

    pub fn stage_all(&mut self) {
        self.write(WriteKind::Stage, git_args::stage_all());
    }

    /// 구획 머리의 `+`: 모두 스테이징하거나(`paths`가 None), 주어진 경로들만 스테이징한다.
    pub fn stage_group(
        &mut self,
        paths: Option<Vec<String>>,
    ) {
        match paths {
            Some(paths) => self.write(WriteKind::Stage, git_args::stage(&paths)),
            None => self.stage_all(),
        }
    }

    pub fn unstage(
        &mut self,
        path: &str,
    ) {
        let args = git_args::unstage(&[path.to_string()], self.has_commit());
        self.write(WriteKind::Unstage, args);
    }

    pub fn unstage_all(&mut self) {
        let args = git_args::unstage_all(self.has_commit());
        self.write(WriteKind::Unstage, args);
    }

    pub fn commit(
        &mut self,
        message: &str,
    ) {
        self.committing = self.ready().is_some();
        self.write(WriteKind::Commit, git_args::commit(message));
    }

    pub fn discard(
        &mut self,
        change: &Change,
    ) {
        self.write(WriteKind::Discard, git_args::discard(change));
    }

    /// 마지막으로 읽은 가지·원격·stash 수·최근 커밋. 아직 읽지 않았으면 None이다.
    pub fn refs(&self) -> Option<&Refs> {
        self.refs.as_ref()
    }

    /// 로컬 가지(최근 커밋 순). 아직 읽지 않았으면 빈 목록이다.
    pub fn branches(&self) -> &[String] {
        self.refs.as_ref().map_or(&[], |refs| refs.branches.as_slice())
    }

    /// 최근 커밋(새 것부터).
    pub fn commits(&self) -> &[Commit] {
        self.refs.as_ref().map_or(&[], |refs| refs.commits.as_slice())
    }

    pub fn n_stashes(&self) -> usize {
        self.refs.as_ref().map_or(0, |refs| refs.n_stashes)
    }

    /// 원격이 하나라도 있는지. 아직 읽지 않았으면 거짓이다.
    pub fn has_remote(&self) -> bool {
        self.refs.as_ref().is_some_and(|refs| !refs.remotes.is_empty())
    }

    /// fetch·pull·push 중 하나가 진행 중이다(자동 fetch 포함).
    pub fn is_network_busy(&self) -> bool {
        self.writes_in_flight.iter().any(|kind| kind.is_network())
    }

    /// 진행 중인 일 중 화면에 보일 것의 글자(`Pushing…`). 없으면 None이다.
    pub fn progress_label(&self) -> Option<&'static str> {
        self.writes_in_flight.iter().find_map(|kind| kind.progress_label())
    }

    /// 가지·원격·stash·이력을 다시 읽게 한다(새로 고침 단추·Source control 보기 열기). 자동 fetch 설정도 다시 읽는다.
    pub fn refresh_refs(&mut self) {
        if let Some(root) = self.ready().map(|repo| repo.root.clone()) {
            self.auto_fetch = Settings::load().git_autofetch();
            self.send(Job::Refs { root });
        }
    }

    /// 가지 `name`으로 전환한다. 실패(변경이 덮일 때 등)는 쓰기 결과로 git의 첫 줄이 온다.
    pub fn checkout(
        &mut self,
        name: &str,
    ) -> Result<(), String> {
        self.switch_ready().map(|()| self.write(WriteKind::Checkout, git_args::checkout(name)))
    }

    /// 지금 커밋에서 새 가지 `name`을 만들고 전환한다.
    pub fn create_branch(
        &mut self,
        name: &str,
    ) -> Result<(), String> {
        self.switch_ready().map(|()| self.write(WriteKind::CreateBranch, git_args::create_branch(name)))
    }

    /// 원격 일을 시작할 수 있는지: 저장소를 읽었고 원격이 있으며 다른 원격 일이 진행 중이지 않다. 안 되면 사용자에게 보일 이유다.
    fn network_ready(&self) -> Result<(), String> {
        if self.ready().is_none() {
            Err("No Git repository.".to_string())
        } else if !self.has_remote() {
            Err("This repository has no remote. Add one with `git remote add`.".to_string())
        } else if self.is_network_busy() {
            Err("Another fetch, pull or push is still running.".to_string())
        } else {
            Ok(())
        }
    }

    /// 원격의 새 커밋을 받아 온다. 시작하지 못하면 이유를 돌려준다.
    pub fn fetch(&mut self) -> Result<(), String> {
        let ready = self.network_ready();
        if let (Ok(()), Some(root)) = (&ready, self.ready().map(|repo| repo.root.clone())) {
            note_fetch(&root, Instant::now());
            self.write(WriteKind::Fetch, git_args::fetch());
        }
        ready
    }

    /// 추적 가지의 새 커밋을 받아 합친다. 시작하지 못하면 이유를 돌려준다.
    pub fn pull(&mut self) -> Result<(), String> {
        let ready = self.network_ready().and_then(|()| self.switch_ready()).and_then(|()| {
            match self.ready().map(|repo| repo.status.upstream.is_some()) {
                Some(true) => Ok(()),
                _ => Err("This branch has no upstream branch to pull from. Push it first.".to_string()),
            }
        });
        if ready.is_ok() {
            self.write(WriteKind::Pull, git_args::pull());
        }
        ready
    }

    /// 지금 가지를 밀어 올린다. 추적 가지가 없으면 `--set-upstream <원격> <가지>`로 정하며 올린다. 시작하지 못하면 이유를 돌려준다.
    pub fn push(&mut self) -> Result<(), String> {
        let remotes = self.refs.as_ref().map(|refs| refs.remotes.clone()).unwrap_or_default();
        let plan = self.ready().map(|repo| push_plan(&repo.status, &remotes));
        let args = match plan {
            Some(PushPlan::Upstream) => Ok(git_args::push(None)),
            Some(PushPlan::SetUpstream { remote, branch }) => Ok(git_args::push(Some((&remote, &branch)))),
            Some(PushPlan::NoBranch) => Err("Switch to a branch before pushing.".to_string()),
            // 원격이 없거나 저장소를 아직 읽지 않았다: 보일 이유는 아래 원격 일 공통 검사가 정한다.
            Some(PushPlan::NoRemote) | None => Err(String::new()),
        };
        self.network_ready().and(args).map(|args| self.write(WriteKind::Push, args))
    }

    /// 작업 폴더와 스테이징의 변경을 넣어 둔다.
    pub fn stash_push(&mut self) -> Result<(), String> {
        self.switch_ready().map(|()| self.write(WriteKind::StashPush, git_args::stash_push()))
    }

    /// 가장 최근에 넣어 둔 변경을 꺼낸다.
    pub fn stash_pop(&mut self) -> Result<(), String> {
        self.switch_ready().map(|()| self.write(WriteKind::StashPop, git_args::stash_pop()))
    }

    /// 커밋 `hash`의 변경 전체 읽기를 시킨다. 결과는 `take_diff`로 `key`와 함께 온다.
    pub fn request_commit_diff(
        &mut self,
        key: String,
        hash: String,
    ) {
        if let Some(root) = self.ready().map(|repo| repo.root.clone()) {
            self.send(Job::CommitDiff { key, root, hash });
        }
    }

    /// 변경 하나의 diff 읽기를 시킨다. 결과는 `take_diff`로 `key`와 함께 온다.
    pub fn request_diff(
        &mut self,
        key: String,
        change: Change,
    ) {
        if let Some(root) = self.ready().map(|repo| repo.root.clone()) {
            self.send(Job::Diff { key, root, change });
        }
    }

    /// 지금 읽은 변경 목록에서 `section`의 `n`번째(0부터) 행.
    pub fn nth_in(
        &self,
        section: Section,
        n: usize,
    ) -> Option<&Change> {
        self.ready().and_then(|repo| repo.status.changes.iter().filter(|change| change.section == section).nth(n))
    }

    /// 절대 경로의 파일이 가진 변경 하나. `staged`가 참이면 스테이징된 변경, 거짓이면 작업 폴더 쪽(병합 충돌 포함)이다.
    pub fn change_for(
        &self,
        path: &str,
        staged: bool,
    ) -> Option<Change> {
        let repo = self.ready()?;
        let wanted = folder_identity(path);
        repo.status
            .changes
            .iter()
            .filter(|change| (change.section == Section::Staged) == staged && change.section != Section::Untracked)
            .find(|change| folder_identity(&child_path(&repo.root, &change.path)) == wanted)
            .cloned()
    }

    /// 파일 경로(절대)가 추적하지 않는 새 파일인지.
    pub fn is_untracked(
        &self,
        path: &str,
    ) -> bool {
        self.marks.file(path).is_some_and(|mark| mark.letter == paddock_core::git_status::Letter::Untracked)
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use paddock_core::git_status::Section;

    use super::*;
    use crate::git::status::test_repo::{TestRepo, git_in};
    use crate::test_support::TempHome;

    /// 조건이 될 때까지 20 ms 간격으로 `tick`을 돌린다.
    fn drive(
        state: &mut GitState,
        within: Duration,
        mut done: impl FnMut(&GitState) -> bool,
    ) -> bool {
        let deadline = Instant::now() + within;
        let mut reached = done(state);
        while !reached && Instant::now() < deadline {
            state.tick(Instant::now());
            std::thread::sleep(Duration::from_millis(20));
            reached = done(state);
        }
        reached
    }

    #[test]
    fn test_c_d52_status_runs_once_per_debounce_window() {
        let _home = TempHome::new();
        let repo = TestRepo::new();
        repo.write("tracked.txt", "1\n");
        repo.commit_all();
        let mut state = GitState::default();
        state.show(Some(&repo.root()), Instant::now());
        assert!(drive(&mut state, Duration::from_secs(10), |s| s.ready().is_some()), "the first read");
        assert_eq!(state.n_status_runs(), 1);
        // 감시가 걸릴 시간을 준 뒤 파일 셋을 잇달아 만든다.
        drive(&mut state, Duration::from_millis(600), |_| false);
        for name in ["n1.txt", "n2.txt", "n3.txt"] {
            repo.write(name, "x\n");
            std::thread::sleep(Duration::from_millis(30));
        }
        assert!(
            drive(&mut state, Duration::from_secs(10), |s| s
                .ready()
                .is_some_and(|r| r.status.n_in(Section::Untracked) == 3)),
            "the three new files show up"
        );
        assert_eq!(state.n_status_runs(), 2, "three events in one window are one run");
        // 더 이상 변경이 없으면 더 돌지 않는다.
        drive(&mut state, Duration::from_secs(4), |_| false);
        assert_eq!(state.n_status_runs(), 2, "idle means no runs");
    }

    #[test]
    fn test_c_d52_a_stage_from_another_program_shows_up_through_the_index_event() {
        let _home = TempHome::new();
        let repo = TestRepo::new();
        repo.write("a.txt", "1\n");
        repo.commit_all();
        repo.write("a.txt", "2\n");
        let mut state = GitState::default();
        state.show(Some(&repo.root()), Instant::now());
        assert!(drive(&mut state, Duration::from_secs(10), |s| s
            .ready()
            .is_some_and(|r| r.status.n_in(Section::Changes) == 1)));
        drive(&mut state, Duration::from_millis(600), |_| false);
        git_in(repo.path(), &["add", "a.txt"]);
        assert!(
            drive(&mut state, Duration::from_secs(10), |s| s
                .ready()
                .is_some_and(|r| r.status.n_in(Section::Staged) == 1)),
            "a git command typed in a terminal changes .git/index, which is watched"
        );
    }

    #[test]
    fn test_moving_between_folders_of_the_same_repository_keeps_the_root_the_marks_and_the_gate() {
        let _home = TempHome::new();
        let repo = TestRepo::new();
        repo.write("sub/a.txt", "1\n");
        repo.write("other/b.txt", "1\n");
        repo.commit_all();
        repo.write("sub/a.txt", "2\n");
        let mut state = GitState::default();
        state.show(Some(&repo.root()), Instant::now());
        assert!(drive(&mut state, Duration::from_secs(10), |s| s.ready().is_some_and(|r| r.status.n_changes() == 1)));
        let runs = state.n_status_runs();
        let generation = state.generation();
        for folder in ["sub", "other", "sub", "other"] {
            state.show(Some(&format!("{}/{folder}", repo.root())), Instant::now());
            assert!(state.ready().is_some(), "the repository stays read while moving inside it");
            assert!(!state.marks().is_empty());
        }
        drive(&mut state, Duration::from_millis(4_000), |_| false);
        assert_eq!(state.n_status_runs(), runs, "cd between folders of one repository runs nothing");
        assert_eq!(state.generation(), generation);
        assert!(state.covers(&format!("{}/sub", repo.root())) && !state.covers("/elsewhere"));
        // 다른 저장소(또는 저장소 밖) 폴더로 가면 새로 읽는다.
        let other = tempfile::tempdir().unwrap();
        state.show(Some(&other.path().to_string_lossy()), Instant::now());
        assert_eq!(*state.repo(), Repo::Reading);
    }

    #[test]
    fn test_c_d52_a_folder_that_becomes_a_repository_later_is_noticed_through_dot_git_head() {
        let _home = TempHome::new();
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().to_string_lossy().to_string();
        let mut state = GitState::default();
        state.show(Some(&folder), Instant::now());
        assert!(
            drive(&mut state, Duration::from_secs(10), |s| *s.repo() == Repo::NoRepository),
            "not a repository yet"
        );
        drive(&mut state, Duration::from_millis(600), |_| false);
        git_in(dir.path(), &["init", "-q", "-b", "main"]);
        assert!(
            drive(&mut state, Duration::from_secs(10), |s| s.ready().is_some()),
            "git init creates .git/HEAD, which is watched"
        );
    }

    #[test]
    fn test_c_d52_a_wsl_folder_runs_only_for_the_gates_and_never_while_idle() {
        let _home = TempHome::new();
        let folder = r"\\wsl.localhost\Ubuntu\home\me\proj";
        let mut state = GitState::default();
        assert!(!state.covers(folder));
        state.show(Some(folder), Instant::now());
        assert!(state.is_wsl());
        assert!(state.covers(r"\\wsl.localhost\Ubuntu\home\me\proj\src"));
        assert!(!state.covers(r"\\wsl.localhost\Ubuntu\home\me\other"));
        drive(&mut state, Duration::from_secs(2), |s| s.n_status_runs() == 1);
        assert_eq!(state.n_status_runs(), 1, "showing the folder reads it once");
        drive(&mut state, Duration::from_millis(3_300), |_| false);
        assert_eq!(state.n_status_runs(), 1, "idle: no further runs");
        state.note(Trigger::Output, Instant::now());
        drive(&mut state, Duration::from_secs(2), |s| s.n_status_runs() == 2);
        assert_eq!(state.n_status_runs(), 2, "terminal output in the folder opens the gate");
    }

    #[test]
    fn test_c_d53_write_results_come_back_and_the_list_updates_after_a_stage() {
        let _home = TempHome::new();
        let repo = TestRepo::new();
        repo.write("a.txt", "1\n");
        let mut state = GitState::default();
        state.show(Some(&repo.root()), Instant::now());
        assert!(drive(&mut state, Duration::from_secs(10), |s| s
            .ready()
            .is_some_and(|r| r.status.n_in(Section::Untracked) == 1)));
        state.stage("a.txt");
        assert!(state.is_writing());
        assert!(drive(&mut state, Duration::from_secs(10), |s| s
            .ready()
            .is_some_and(|r| r.status.n_in(Section::Staged) == 1)));
        let result = state.take_written().expect("a write result");
        assert_eq!((result.kind, result.result), (WriteKind::Stage, Ok(())));
        assert!(!state.is_writing());
    }

    #[test]
    fn test_branches_stash_and_history_are_read_and_checkout_and_stash_change_them() {
        let _home = TempHome::new();
        let repo = TestRepo::new();
        repo.write("a.txt", "1\n");
        repo.commit_all();
        let mut state = GitState::default();
        state.show(Some(&repo.root()), Instant::now());
        assert!(drive(&mut state, Duration::from_secs(10), |s| s.branches() == ["main"] && s.commits().len() == 1));
        assert!(!state.has_remote(), "a repository without remotes");
        assert_eq!(state.create_branch("feature"), Ok(()));
        assert!(state.checkout("main").is_err(), "a second switch waits for the first");
        assert!(drive(&mut state, Duration::from_secs(10), |s| s.branch_label().as_deref() == Some("feature")
            && s.branches().len() == 2));
        assert_eq!(state.checkout("main"), Ok(()));
        assert!(drive(&mut state, Duration::from_secs(10), |s| s.branch_label().as_deref() == Some("main")));
        repo.write("a.txt", "2\n");
        state.note(Trigger::Written, Instant::now());
        assert!(drive(&mut state, Duration::from_secs(10), |s| s.n_changes() == 1));
        assert_eq!(state.stash_push(), Ok(()));
        assert!(state.stash_pop().is_err(), "a pop waits for the push");
        assert!(drive(&mut state, Duration::from_secs(10), |s| s.n_stashes() == 1 && s.n_changes() == 0));
        assert_eq!(state.stash_pop(), Ok(()));
        assert!(drive(&mut state, Duration::from_secs(10), |s| s.n_stashes() == 0 && s.n_changes() == 1));
        while state.take_written().is_some() {}
        assert_eq!(state.checkout("no-such-branch"), Ok(()));
        assert!(drive(&mut state, Duration::from_secs(10), |s| !s.is_writing()));
        let failed = state.take_written().expect("the checkout result");
        assert_eq!(failed.kind, WriteKind::Checkout);
        assert!(failed.result.is_err_and(|message| !message.is_empty()), "git's reason comes back");
    }

    #[test]
    fn test_push_without_an_upstream_sets_it_and_a_new_commit_counts_as_ahead() {
        let _home = TempHome::new();
        let remote = tempfile::tempdir().unwrap();
        git_in(remote.path(), &["init", "-q", "--bare", "-b", "main"]);
        let repo = TestRepo::new();
        repo.write("a.txt", "1\n");
        repo.commit_all();
        git_in(repo.path(), &["remote", "add", "origin", &remote.path().to_string_lossy()]);
        let mut state = GitState::default();
        state.show(Some(&repo.root()), Instant::now());
        assert!(drive(&mut state, Duration::from_secs(10), |s| s.has_remote() && !s.is_network_busy()));
        assert!(state.pull().is_err(), "no upstream to pull from yet");
        assert_eq!(state.push(), Ok(()));
        assert!(state.is_network_busy() && state.progress_label() == Some("Pushing\u{2026}"));
        assert!(state.network.is_some(), "the push runs on the network worker, not the status worker");
        assert!(drive(&mut state, Duration::from_secs(20), |s| s.ready().is_some_and(|r| r
            .status
            .upstream
            .as_deref()
            == Some("origin/main"))));
        repo.write("b.txt", "1\n");
        repo.commit_all();
        state.note(Trigger::Written, Instant::now());
        assert!(drive(&mut state, Duration::from_secs(10), |s| s.ready().is_some_and(|r| r.status.n_ahead == 1)));
        assert_eq!(state.fetch(), Ok(()));
        assert_eq!(state.fetch(), Err("Another fetch, pull or push is still running.".to_string()));
        assert!(drive(&mut state, Duration::from_secs(20), |s| !s.is_network_busy()));
    }

    #[test]
    fn test_a_git_thread_that_died_makes_the_window_show_unavailable() {
        let _home = TempHome::new();
        let mut state = GitState::default();
        let now = Instant::now();
        state.show(Some("/not/read/yet"), now);
        // 읽는 중에 작업 스레드가 사라진 상태. 대기 중인 읽기 요청을 비워, 실패 뒤의 tick이 새 읽기(실제 스레드)를 띄우지 않게 한다.
        state.service = Some(GitService::stopped());
        state.gate = Gate::new(false);
        assert_eq!(*state.repo(), Repo::Reading);
        assert!(state.tick(now), "the loss is a visible change");
        assert!(matches!(state.repo(), Repo::Unavailable(message) if message == STOPPED_NOTICE), "{:?}", state.repo());
    }

    #[test]
    fn test_a_git_thread_that_died_frees_the_waiting_writes_and_the_commit_marker() {
        let _home = TempHome::new();
        let mut state = GitState::default();
        let now = Instant::now();
        // 폴더가 없으면 실패 뒤의 tick이 새 읽기(실제 스레드)를 띄우지 않는다.
        state.service = Some(GitService::stopped());
        state.writes_in_flight.push(WriteKind::Commit);
        state.committing = true;
        assert!(state.is_writing() && state.is_committing());
        assert!(state.tick(now), "the loss is a visible change");
        assert!(!state.is_writing() && !state.is_committing());
        let written = state.take_written().expect("the commit is reported as failed");
        assert_eq!((written.kind, written.result), (WriteKind::Commit, Err(STOPPED_NOTICE.to_string())));
    }

    #[test]
    fn test_a_failed_git_job_frees_the_gate_and_the_write_marker_like_a_result_would() {
        let _home = TempHome::new();
        let mut state = GitState::default();
        let now = Instant::now();
        state.show(Some("/p"), now);
        // 일을 받지 않는 서비스: 읽기 실패 뒤의 감시 걸기가 실제 스레드를 깨우지 않는다.
        state.service = Some(GitService::stopped());
        state.writes_in_flight.push(WriteKind::Stage);
        let changed = state.apply(Event::Failed(FailedJob::Write { kind: WriteKind::Stage }), now);
        assert!(changed && !state.is_writing());
        let changed = state.apply(Event::Failed(FailedJob::Status { folder: "/p".to_string() }), now);
        assert!(changed);
        assert!(matches!(state.repo(), Repo::Unavailable(_)));
        state.apply(Event::Failed(FailedJob::Diff { key: "k".to_string() }), now);
        assert_eq!(state.take_diff(), Some(("k".to_string(), Err(STOPPED_NOTICE.to_string()))));
    }
}
