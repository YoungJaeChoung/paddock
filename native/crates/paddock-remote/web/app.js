"use strict";

(() => {
  const els = {
    btnBack: document.getElementById("btn-back"),
    topbarTitle: document.getElementById("topbar-title"),
    connBadge: document.getElementById("conn-badge"),
    connLabel: document.getElementById("conn-label"),
    btnNew: document.getElementById("btn-new"),
    btnEmptyNew: document.getElementById("btn-empty-new"),
    toast: document.getElementById("toast"),
    pairView: document.getElementById("pair-view"),
    pairForm: document.getElementById("pair-form"),
    pairName: document.getElementById("pair-name"),
    pairCode: document.getElementById("pair-code"),
    pairError: document.getElementById("pair-error"),
    pairSubmit: document.getElementById("pair-submit"),
    workspace: document.getElementById("workspace"),
    terminalList: document.getElementById("terminal-list"),
    emptyList: document.getElementById("empty-list"),
    termPlaceholder: document.getElementById("term-placeholder"),
    termActive: document.getElementById("term-active"),
    termMetaTitle: document.getElementById("term-meta-title"),
    termMetaSize: document.getElementById("term-meta-size"),
    termScreenWrap: document.getElementById("term-screen-wrap"),
    termScreen: document.getElementById("term-screen"),
    keyStrip: document.getElementById("key-strip"),
    keyCtrl: document.getElementById("key-ctrl"),
    composeForm: document.getElementById("compose-form"),
    composeInput: document.getElementById("compose-input"),
    newModal: document.getElementById("new-modal"),
    newCancel: document.getElementById("new-cancel"),
    folderChoices: document.getElementById("folder-choices"),
  };

  /**
   * 경량 ANSI/VT100 터미널 버퍼.
   * 모든 글자는 textContent로만 그려 터미널 출력이 스크립트나 링크로 동작하지 않는다.
   */
  class ScreenBuffer {
    constructor(cols = 80, rows = 24) {
      this.cols = cols;
      this.rows = rows;
      this.scrollback = [];
      this.maxScrollback = 1200;
      // 출력에 섞인 큰 값이 폰을 멈추지 않게 하는 상한: 한 줄의 최대 글자 수와 한 번의 커서 이동·위치 지정 최대 줄 수.
      this.maxLineLength = 1000;
      this.maxMove = 500;
      this.reset();
    }

    reset() {
      this.scrollback = [];
      this.lines = [""];
      this.row = 0;
      this.col = 0;
      this.state = "normal";
      this.csi = "";
      this.oscEsc = false;
      this.decoder = new TextDecoder("utf-8", { fatal: false });
    }

    resize(cols, rows) {
      if (cols > 0) this.cols = cols;
      if (rows > 0) this.rows = rows;
    }

    feed(uint8) {
      const text = this.decoder.decode(uint8, { stream: true });
      for (let i = 0; i < text.length; i++) {
        this.putChar(text[i]);
      }
    }

    ensureRow(r) {
      while (this.lines.length <= r) {
        this.lines.push("");
      }
      if (this.lines.length > this.rows * 4) {
        const drop = this.lines.length - this.rows * 2;
        const moved = this.lines.splice(0, drop);
        this.scrollback.push(...moved);
        if (this.scrollback.length > this.maxScrollback) {
          this.scrollback.splice(0, this.scrollback.length - this.maxScrollback);
        }
        this.row = Math.max(0, this.row - drop);
      }
    }

    putChar(ch) {
      const code = ch.charCodeAt(0);
      if (this.state === "esc") {
        if (ch === "[") {
          this.state = "csi";
          this.csi = "";
        } else if (ch === "]") {
          this.state = "osc";
          this.oscEsc = false;
        } else if (ch === "(" || ch === ")") {
          this.state = "charset";
        } else {
          this.state = "normal";
        }
        return;
      }
      if (this.state === "charset") {
        this.state = "normal";
        return;
      }
      if (this.state === "osc") {
        if (code === 7) {
          this.state = "normal";
        } else if (this.oscEsc && ch === "\\") {
          this.state = "normal";
        } else {
          this.oscEsc = code === 27;
        }
        return;
      }
      if (this.state === "csi") {
        if (code >= 0x40 && code <= 0x7e) {
          this.applyCsi(ch, this.csi);
          this.state = "normal";
          this.csi = "";
        } else if (this.csi.length < 64) {
          this.csi += ch;
        } else {
          this.state = "normal";
          this.csi = "";
        }
        return;
      }

      if (code === 27) {
        this.state = "esc";
        return;
      }
      if (ch === "\r") {
        this.col = 0;
        return;
      }
      if (ch === "\n") {
        this.row += 1;
        this.col = 0;
        this.ensureRow(this.row);
        return;
      }
      if (ch === "\b") {
        this.col = Math.max(0, this.col - 1);
        return;
      }
      if (ch === "\t") {
        const next = ((this.col >> 3) + 1) << 3;
        while (this.col < next) this.writePrintable(" ");
        return;
      }
      if (code < 32 || code === 127) {
        return;
      }
      this.writePrintable(ch);
    }

    writePrintable(ch) {
      if (this.col >= this.maxLineLength) return;
      this.ensureRow(this.row);
      let line = this.lines[this.row];
      if (this.col > line.length) {
        line += " ".repeat(this.col - line.length);
      }
      if (this.col === line.length) {
        line += ch;
      } else {
        line = line.slice(0, this.col) + ch + line.slice(this.col + 1);
      }
      this.lines[this.row] = line;
      this.col += 1;
    }

    applyCsi(cmd, raw) {
      const clean = raw.replace(/^[?>=]/, "");
      const params = clean === "" ? [] : clean.split(";").map((s) => parseInt(s, 10) || 0);
      const n = params[0] || 1;
      const rowStep = Math.min(n, this.maxMove);
      const colStep = Math.min(n, this.maxLineLength);
      if (cmd === "J") {
        const mode = params[0] || 0;
        if (mode === 2 || mode === 3) {
          this.lines = [""];
          this.row = 0;
          this.col = 0;
        } else if (mode === 0) {
          this.ensureRow(this.row);
          this.lines[this.row] = this.lines[this.row].slice(0, this.col);
          this.lines.length = this.row + 1;
        }
      } else if (cmd === "K") {
        this.ensureRow(this.row);
        const mode = params[0] || 0;
        if (mode === 0) {
          this.lines[this.row] = this.lines[this.row].slice(0, this.col);
        } else if (mode === 2) {
          this.lines[this.row] = "";
        }
      } else if (cmd === "H" || cmd === "f") {
        const r = Math.min(Math.max(1, params[0] || 1) - 1, this.maxMove);
        const c = Math.min(Math.max(1, params[1] || 1) - 1, this.maxLineLength);
        const base = Math.max(0, this.lines.length - this.rows);
        this.row = base + r;
        this.col = c;
        this.ensureRow(this.row);
      } else if (cmd === "A") {
        this.row = Math.max(0, this.row - rowStep);
      } else if (cmd === "B") {
        this.row += rowStep;
        this.ensureRow(this.row);
      } else if (cmd === "C") {
        this.col = Math.min(this.col + colStep, this.maxLineLength);
      } else if (cmd === "D") {
        this.col = Math.max(0, this.col - colStep);
      } else if (cmd === "G") {
        this.col = Math.min(Math.max(0, (params[0] || 1) - 1), this.maxLineLength);
      }
    }

    renderText() {
      const all = this.scrollback.concat(this.lines);
      return all.join("\n");
    }
  }

  const state = {
    ws: null,
    retryMs: 1000,
    retryTimer: null,
    connected: false,
    homeDir: null,
    terminals: [],
    prevStatusById: new Map(),
    selectedId: null,
    // 이 기기가 크기를 맞춘 터미널과, 그때 보낸 크기. PC가 크기를 바꾸면 그 터미널은 다음 입력 때 다시 맞춘다.
    sizedByMe: new Set(),
    sentSize: new Map(),
    ctrlArmed: false,
    unseenAlerts: 0,
    screen: new ScreenBuffer(80, 24),
    renderScheduled: false,
  };

  function detectDeviceName() {
    const ua = navigator.userAgent || "";
    const os = /iPhone/.test(ua)
      ? "iPhone"
      : /iPad/.test(ua)
      ? "iPad"
      : /Android/.test(ua)
      ? "Android"
      : /Macintosh/.test(ua)
      ? "Mac"
      : /Windows/.test(ua)
      ? "Windows"
      : "Browser";
    const browser = /CriOS|Chrome/.test(ua) && !/Edg/.test(ua)
      ? "Chrome"
      : /Safari/.test(ua) && !/Chrome/.test(ua)
      ? "Safari"
      : /Firefox/.test(ua)
      ? "Firefox"
      : "Web";
    return `${os} · ${browser}`;
  }

  function extractPairingHash() {
    const hash = window.location.hash || "";
    const match = hash.match(/^#pair=([0-9a-fA-F]{16,64})$/);
    if (!match) return null;
    // 코드가 주소창·기록에 남지 않도록 즉시 제거한다.
    try {
      window.history.replaceState(null, "", window.location.pathname);
    } catch (_) {}
    return match[1];
  }

  function setConnBadge(kind, text) {
    els.connBadge.className = `conn-badge ${kind}`;
    els.connLabel.textContent = text;
  }

  let toastTimer = null;
  function showToast(text) {
    els.toast.textContent = text;
    els.toast.classList.remove("hidden");
    clearTimeout(toastTimer);
    toastTimer = setTimeout(() => els.toast.classList.add("hidden"), 4500);
  }

  function updateTitle() {
    document.title = state.unseenAlerts > 0 ? `(${state.unseenAlerts}) Paddock Remote` : "Paddock Remote";
  }

  function showPairing(prefillCode) {
    els.workspace.classList.add("hidden");
    els.btnNew.classList.add("hidden");
    els.btnBack.classList.add("hidden");
    els.pairView.classList.remove("hidden");
    if (!els.pairName.value) {
      els.pairName.value = detectDeviceName();
    }
    if (prefillCode) {
      els.pairCode.value = prefillCode;
    }
    setConnBadge("auth", "Pairing required");
  }

  function showWorkspace() {
    els.pairView.classList.add("hidden");
    els.workspace.classList.remove("hidden");
    els.btnNew.classList.remove("hidden");
    syncBackButton();
  }

  function syncBackButton() {
    const isNarrow = window.innerWidth <= 760;
    const viewing = els.workspace.classList.contains("viewing-terminal");
    els.btnBack.classList.toggle("hidden", !(isNarrow && viewing));
  }

  function scheduleRender() {
    if (state.renderScheduled) return;
    state.renderScheduled = true;
    requestAnimationFrame(() => {
      state.renderScheduled = false;
      const wrap = els.termScreenWrap;
      const nearBottom = wrap.scrollHeight - wrap.scrollTop - wrap.clientHeight < 48;
      els.termScreen.textContent = state.screen.renderText();
      if (nearBottom) {
        wrap.scrollTop = wrap.scrollHeight;
      }
    });
  }

  function computeFitSize() {
    const rect = els.termScreenWrap.getBoundingClientRect();
    const charW = 7.6;
    const lineH = 18;
    const cols = Math.max(30, Math.min(200, Math.floor((rect.width - 24) / charW)));
    const rows = Math.max(10, Math.min(80, Math.floor((rect.height - 20) / lineH)));
    return { cols, rows };
  }

  function sendJson(obj) {
    if (state.ws && state.ws.readyState === WebSocket.OPEN) {
      state.ws.send(JSON.stringify(obj));
    }
  }

  function fitSelectedTerminalToThisDevice() {
    const id = state.selectedId;
    const { cols, rows } = computeFitSize();
    state.sizedByMe.add(id);
    state.sentSize.set(id, { cols, rows });
    sendJson({ type: "resize", id, cols, rows });
    state.screen.resize(cols, rows);
    els.termMetaSize.textContent = `${cols}×${rows}`;
    return { cols, rows };
  }

  function ensureSizedOnFirstInput() {
    if (state.selectedId == null) return;
    if (!state.sizedByMe.has(state.selectedId)) {
      fitSelectedTerminalToThisDevice();
    }
  }

  // 서버가 알려 준 터미널 크기가 이 기기가 맞춰 둔 크기와 다르면(PC가 크기를 되찾았다) 다음 입력 때 다시 맞추게 한다.
  function noteTerminalSize(id, cols, rows) {
    const sent = state.sentSize.get(id);
    if (sent && (sent.cols !== cols || sent.rows !== rows)) {
      state.sizedByMe.delete(id);
      state.sentSize.delete(id);
    }
  }

  function sendInput(data) {
    if (state.selectedId == null || !data) return;
    ensureSizedOnFirstInput();
    sendJson({ type: "input", id: state.selectedId, data });
  }

  function statusLabel(term) {
    if (term.status === "blocked") {
      return term.blockedKind ? `Needs input · ${term.blockedKind}` : "Needs input";
    }
    if (term.status === "working") return "Working";
    if (term.status === "exited") return "Exited";
    return "Ready";
  }

  function renderList() {
    els.terminalList.textContent = "";
    els.emptyList.classList.toggle("hidden", state.terminals.length > 0);
    for (const term of state.terminals) {
      const btn = document.createElement("button");
      btn.type = "button";
      btn.className = "term-card";
      if (term.id === state.selectedId) btn.classList.add("selected");
      if (term.status === "blocked") btn.classList.add("blocked");

      const top = document.createElement("div");
      top.className = "term-card-top";

      const folder = document.createElement("span");
      folder.className = "term-folder";
      folder.textContent = term.folder;

      const pill = document.createElement("span");
      pill.className = `status-pill ${term.status}`;
      pill.textContent = statusLabel(term);

      top.appendChild(folder);
      top.appendChild(pill);

      const sub = document.createElement("div");
      sub.className = "term-sub";
      sub.textContent = `${term.program} · #${term.id}`;

      btn.appendChild(top);
      btn.appendChild(sub);
      btn.addEventListener("click", () => selectTerminal(term.id));
      els.terminalList.appendChild(btn);
    }
  }

  function checkListAlerts(nextList) {
    if (state.prevStatusById.size === 0) {
      for (const t of nextList) state.prevStatusById.set(t.id, t.status);
      return;
    }
    for (const t of nextList) {
      const prev = state.prevStatusById.get(t.id);
      if (prev && prev !== t.status) {
        if (t.status === "blocked") {
          state.unseenAlerts += 1;
          updateTitle();
          showToast(`${t.folder} (${t.program}) needs input`);
        } else if (prev === "working" && t.status === "idle") {
          state.unseenAlerts += 1;
          updateTitle();
          showToast(`${t.folder} (${t.program}) finished`);
        }
      }
    }
    state.prevStatusById.clear();
    for (const t of nextList) state.prevStatusById.set(t.id, t.status);
  }

  function selectTerminal(id) {
    state.selectedId = id;
    state.unseenAlerts = 0;
    updateTitle();
    state.screen.reset();
    els.termScreen.textContent = "";
    els.termPlaceholder.classList.add("hidden");
    els.termActive.classList.remove("hidden");
    els.workspace.classList.add("viewing-terminal");
    syncBackButton();

    const term = state.terminals.find((t) => t.id === id);
    if (term) {
      els.termMetaTitle.textContent = `${term.folder} · ${term.program}`;
      els.termMetaSize.textContent = `${term.cols}×${term.rows}`;
      state.screen.resize(term.cols, term.rows);
    }
    renderList();
    sendJson({ type: "watch", id });
  }

  function connectWs() {
    clearTimeout(state.retryTimer);
    if (state.ws) {
      try { state.ws.close(); } catch (_) {}
      state.ws = null;
    }
    setConnBadge("connecting", "Connecting…");
    const proto = window.location.protocol === "https:" ? "wss:" : "ws:";
    const ws = new WebSocket(`${proto}//${window.location.host}/ws`);
    ws.binaryType = "arraybuffer";
    state.ws = ws;
    let opened = false;

    ws.addEventListener("open", () => {
      opened = true;
      state.connected = true;
      state.retryMs = 1000;
      setConnBadge("connected", "Connected");
      showWorkspace();
      if (state.selectedId != null) {
        state.screen.reset();
        sendJson({ type: "watch", id: state.selectedId });
      }
    });

    ws.addEventListener("message", (event) => {
      if (event.data instanceof ArrayBuffer) {
        const view = new DataView(event.data);
        if (event.data.byteLength < 4) return;
        const id = view.getUint32(0, false);
        if (id !== state.selectedId) return;
        state.screen.feed(new Uint8Array(event.data, 4));
        scheduleRender();
        return;
      }
      let msg;
      try {
        msg = JSON.parse(event.data);
      } catch (_) {
        return;
      }
      if (msg.type === "hello") {
        state.homeDir = msg.homeDir || null;
        if (!msg.daemonCompatible) {
          showToast("Restart Paddock terminals on your computer to enable remote access.");
        }
      } else if (msg.type === "list") {
        checkListAlerts(msg.terminals || []);
        state.terminals = msg.terminals || [];
        renderList();
        if (state.selectedId != null) {
          const found = state.terminals.find((t) => t.id === state.selectedId);
          if (found) {
            els.termMetaTitle.textContent = `${found.folder} · ${found.program}`;
          }
        }
      } else if (msg.type === "watched") {
        noteTerminalSize(msg.id, msg.cols, msg.rows);
        if (msg.id === state.selectedId) {
          state.screen.resize(msg.cols, msg.rows);
          els.termMetaSize.textContent = `${msg.cols}×${msg.rows}`;
        }
      } else if (msg.type === "resync") {
        if (msg.id === state.selectedId) {
          state.screen.reset();
          scheduleRender();
        }
      } else if (msg.type === "resized") {
        noteTerminalSize(msg.id, msg.cols, msg.rows);
        if (msg.id === state.selectedId) {
          state.screen.resize(msg.cols, msg.rows);
          els.termMetaSize.textContent = `${msg.cols}×${msg.rows}`;
        }
      } else if (msg.type === "exited") {
        if (msg.id === state.selectedId) {
          showToast(`Terminal exited (code ${msg.code})`);
        }
      } else if (msg.type === "error" && msg.message) {
        showToast(msg.message);
      }
    });

    ws.addEventListener("close", () => {
      // 이미 새 연결로 바뀌었으면 옛 연결의 닫힘은 무시한다.
      if (state.ws !== ws) return;
      state.connected = false;
      setConnBadge("connecting", "Reconnecting…");
      if (!opened) {
        // 승격에 실패한 이유는 브라우저가 알려 주지 않는다. 서버에 이 기기의 페어링이 유효한지 물어,
        // 폐기됐거나 등록된 적 없을 때만 페어링 화면으로 가고 그 밖에는(재시작·망 끊김·연결 수 초과) 간격을 늘려 다시 붙는다.
        needsPairing().then((unpaired) => {
          if (state.ws !== ws) return;
          if (unpaired) {
            showPairing();
          } else {
            scheduleReconnect();
          }
        });
        return;
      }
      scheduleReconnect();
    });
  }

  function scheduleReconnect() {
    const wait = state.retryMs;
    state.retryMs = Math.min(30000, state.retryMs * 2);
    state.retryTimer = setTimeout(connectWs, wait);
  }

  // 서버가 이 기기의 토큰을 거부(401)할 때만 참이다. 서버에 닿지 못하거나 다른 오류면 거짓이라 다시 붙어 본다.
  async function needsPairing() {
    let unpaired = false;
    try {
      const res = await fetch("/session", { cache: "no-store" });
      unpaired = res.status === 401;
    } catch (_) {}
    return unpaired;
  }

  // 페어링 제출
  els.pairForm.addEventListener("submit", async (event) => {
    event.preventDefault();
    els.pairError.classList.add("hidden");
    const code = els.pairCode.value.trim();
    const name = els.pairName.value.trim() || detectDeviceName();
    if (!code) {
      els.pairError.textContent = "Please enter the pairing code.";
      els.pairError.classList.remove("hidden");
      return;
    }
    els.pairSubmit.disabled = true;
    try {
      const res = await fetch("/pair", {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({ code, name }),
      });
      if (res.ok) {
        els.pairCode.value = "";
        showWorkspace();
        connectWs();
      } else {
        els.pairError.textContent = "Pairing failed. Check the code or reopen Add device in Paddock.";
        els.pairError.classList.remove("hidden");
      }
    } catch (_) {
      els.pairError.textContent = "Could not reach Paddock. Check that Tailscale is on.";
      els.pairError.classList.remove("hidden");
    } finally {
      els.pairSubmit.disabled = false;
    }
  });

  // 뒤로가기(모바일)
  els.btnBack.addEventListener("click", () => {
    els.workspace.classList.remove("viewing-terminal");
    syncBackButton();
  });

  // 가상 키 줄
  els.keyStrip.addEventListener("click", (event) => {
    const btn = event.target.closest("button[data-key]");
    if (!btn) return;
    const key = btn.dataset.key;
    if (key === "ctrl") {
      state.ctrlArmed = !state.ctrlArmed;
      els.keyCtrl.classList.toggle("armed", state.ctrlArmed);
      return;
    }
    if (key === "fit") {
      if (state.selectedId != null) {
        const { cols, rows } = fitSelectedTerminalToThisDevice();
        showToast(`Resized to ${cols}×${rows}`);
      }
      return;
    }
    const map = {
      esc: "\x1b",
      tab: "\t",
      stab: "\x1b[Z",
      ctrlc: "\x03",
      ctrll: "\x0c",
      up: "\x1b[A",
      down: "\x1b[B",
      right: "\x1b[C",
      left: "\x1b[D",
    };
    if (map[key]) sendInput(map[key]);
  });

  // 한글 안전 보낼 글 상자
  function submitCompose() {
    let text = els.composeInput.value;
    if (state.ctrlArmed && text.length === 1) {
      const code = text.toUpperCase().charCodeAt(0);
      if (code >= 64 && code <= 95) {
        sendInput(String.fromCharCode(code - 64));
        els.composeInput.value = "";
        state.ctrlArmed = false;
        els.keyCtrl.classList.remove("armed");
        return;
      }
    }
    sendInput(text + "\r");
    els.composeInput.value = "";
    els.composeInput.style.height = "auto";
  }

  els.composeForm.addEventListener("submit", (event) => {
    event.preventDefault();
    submitCompose();
  });

  els.composeInput.addEventListener("keydown", (event) => {
    if (event.key === "Enter" && !event.shiftKey && !event.isComposing) {
      event.preventDefault();
      submitCompose();
    }
  });

  els.composeInput.addEventListener("input", () => {
    els.composeInput.style.height = "auto";
    els.composeInput.style.height = `${Math.min(110, els.composeInput.scrollHeight)}px`;
  });

  // 새 터미널 폴더 선택 모달
  function openNewModal() {
    els.folderChoices.textContent = "";
    const seen = new Set();
    const folders = [];
    for (const t of state.terminals) {
      if (t.cwd && t.cwdUsableHere !== false && !seen.has(t.cwd)) {
        seen.add(t.cwd);
        folders.push(t.cwd);
      }
    }
    if (state.homeDir && !seen.has(state.homeDir)) {
      folders.push(state.homeDir);
    }
    if (folders.length === 0) {
      folders.push("");
    }
    for (const folder of folders) {
      const btn = document.createElement("button");
      btn.type = "button";
      btn.className = "folder-choice";
      btn.textContent = folder || "Home folder";
      btn.addEventListener("click", () => {
        els.newModal.classList.add("hidden");
        sendJson({ type: "new", cwd: folder || null });
      });
      els.folderChoices.appendChild(btn);
    }
    els.newModal.classList.remove("hidden");
  }

  els.btnNew.addEventListener("click", openNewModal);
  els.btnEmptyNew.addEventListener("click", openNewModal);
  els.newCancel.addEventListener("click", () => els.newModal.classList.add("hidden"));

  window.addEventListener("resize", syncBackButton);
  document.addEventListener("visibilitychange", () => {
    if (!document.hidden) {
      state.unseenAlerts = 0;
      updateTitle();
      if (!state.connected && els.pairView.classList.contains("hidden")) {
        connectWs();
      }
    }
  });

  // 시작: URL에 페어링 코드가 있으면 페어링 화면을 먼저 띄우고, 아니면 WebSocket 연결을 시도한다.
  const hashCode = extractPairingHash();
  if (hashCode) {
    showPairing(hashCode);
  } else {
    connectWs();
  }
})();
