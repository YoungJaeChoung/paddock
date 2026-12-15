#!/bin/bash
# 시험 자료(agy 계정 바꾸기, WSL): 임시 홈 $1에 등록 WSL agy 계정 A·B(배포판 Ubuntu)를 만들고, 실행기가 `WSLTEST`로 알려 준 WSL 임시 홈(예: /tmp/paddock-test-account-switch-agy-wsl)에
# 대화를 흉내 내는 가짜 agy(bash 스크립트)와 PATH를 잡는 .bashrc를 둔다. 앱 자동 점검 빌드는 PADDOCK_TEST_WSL_HOME이 같은 폴더를 가리킬 때만 WSL 계정을 열고 그 셸의 HOME을 이 폴더로 덮는다.
# 가짜 agy: `--gemini_dir=<폴더>`(없으면 $HOME/.gemini)의 antigravity-cli 안에 conversations/<ID>.db·brain/<ID>/·presence/<ID>.lock(flock으로 쥔다)을 만들고
# `STARTED <ID>`(`--conversation <ID>`면 `RESUMED <ID>`)·`GEMINI <폴더>`를 찍는다. A·B 폴더에는 가짜 로그인 정보 파일(antigravity-oauth-token)이 있다.
# TERM을 받으면 `BYE`를 찍고 $HOME/bye.log에 한 줄 남긴 뒤 끝난다(db를 닫는 것까지 흉내 낸다). 실제 agy·실제 계정 폴더는 건드리지 않는다.
H=$1
D=${WSLTEST:?WSLTEST is required}
IDA=11111111-aaaa-4aaa-8aaa-111111111111
IDB=22222222-bbbb-4bbb-8bbb-222222222222
C=$H/.paddock/config
mkdir -p $C $H/.paddock/native
printf '{\n  "version": 1,\n  "profiles": [\n    {"id": "%s", "provider": "agy", "label": "A", "runtime": "wsl", "wslDistribution": "Ubuntu"},\n    {"id": "%s", "provider": "agy", "label": "B", "runtime": "wsl", "wslDistribution": "Ubuntu"}\n  ]\n}\n' $IDA $IDB > $C/account-profiles.json
printf '%s' '{ "terminal.integrated.defaultProfile.windows": "PowerShell" }' > $H/.paddock/native/settings.json
rm -rf "$D"; mkdir -p "$D/bin" "$D/work"
for id in $IDA $IDB; do
    A=$D/.paddock/agent-profiles/$id/agy/antigravity-cli
    mkdir -p "$A/conversations" "$A/brain" "$A/presence"
    echo "FAKE-TOKEN-$id" > "$A/antigravity-oauth-token"
done
printf 'export PATH="$HOME/bin:$PATH"\n' > "$D/.bashrc"
cat > "$D/bin/agy" <<'FAKE'
#!/bin/bash
dir=$HOME/.gemini
conversation=""
while [ $# -gt 0 ]; do
    case "$1" in
        --gemini_dir=*) dir=${1#--gemini_dir=}; shift ;;
        --conversation) conversation=$2; shift 2 ;;
        *) shift ;;
    esac
done
data=$dir/antigravity-cli
sid=${conversation:-${FAKE_SESSION:-aaaaaaaa-1111-4111-8111-000000000001}}
mkdir -p "$data/conversations" "$data/brain/$sid" "$data/presence"
if [ -z "$conversation" ]; then
    echo "db:$sid" > "$data/conversations/$sid.db"
    echo "note" > "$data/brain/$sid/note.md"
fi
exec 9> "$data/presence/$sid.lock"
flock -n 9 || { echo "LOCKED $sid"; exit 3; }
if [ -n "$conversation" ]; then echo "RESUMED $sid"; else echo "STARTED $sid"; fi
echo "GEMINI $dir"
trap 'echo BYE; echo "BYE $sid $$" >> "$HOME/bye.log"; exit 0' TERM
while :; do read -r -t 0.2 line; done
FAKE
chmod +x "$D/bin/agy"
