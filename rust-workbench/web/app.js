(() => {
  "use strict";

  const $ = id => document.getElementById(id);
  const dom = (tag, cls, text) => {
    const n = document.createElement(tag);
    if (cls) n.className = cls;
    if (text !== undefined && text !== null) n.textContent = String(text);
    return n;
  };
  const add = (node, ...children) => { children.filter(Boolean).forEach(c => node.appendChild(c)); return node; };
  const replace = (node, ...children) => node.replaceChildren(...children.filter(Boolean));
  const idKey = id => String(id);
  const LABELS = {
    queued: ["排队中", "neutral"], pending: ["待处理", "pending"], running: ["执行中", "running"],
    done: ["已完成", "done"], completed: ["已完成", "done"], failed: ["失败", "failed"],
    stopped: ["已停止", "failed"], cancelled: ["已取消", "failed"], canceled: ["已取消", "failed"],
    blocked: ["阻塞", "pending"], ready: ["待执行", "neutral"], waiting: ["等待", "pending"],
    waiting_approval: ["等待审批", "pending"], awaiting_approval: ["等待审批", "pending"],
    approved: ["已批准", "done"], denied: ["已拒绝", "failed"], rejected: ["已拒绝", "failed"]
  };
  const stateLabel = value => {
    const key = String(value).toLowerCase();
    return Object.prototype.hasOwnProperty.call(LABELS, key) ? LABELS[key] : [String(value || "未知"), "neutral"];
  };
  const badge = value => { const [label, cls] = stateLabel(value); return dom("span", "badge " + cls, label); };
  const isDone = value => ["done", "completed"].includes(String(value).toLowerCase());
  const isRunning = value => String(value).toLowerCase() === "running";
  const needsDecision = value => ["pending", "queued", "waiting", "requested", "waiting_approval", "awaiting_approval"].includes(String(value).toLowerCase());
  const blank = message => dom("p", "empty", message);
  const list = rows => Array.isArray(rows) ? rows : [];
  let snapshot = null, selected = null, busy = false, connected = false;
  let lastRendered = "", timer = null;
  let connectionFailed = false;
  const openJobs = new Set();
  function uncertain(message) { const error = new Error(message); error.uncertain = true; return error; }

  async function request(path, payload) {
    // All calls stay with the local Rust server; no external service or credentials.
    const controller = new AbortController();
    const timeout = setTimeout(() => controller.abort(), 15000);
    try {
      const options = { headers: { Accept: "application/json" }, cache: "no-store", signal: controller.signal, credentials: "same-origin" };
      if (payload !== undefined) {
        options.method = "POST";
        options.headers["Content-Type"] = "application/json";
        options.body = JSON.stringify(payload);
      }
      const response = await fetch(path, options);
      let data;
      try { data = await response.json(); }
      catch (_) { throw uncertain("服务返回了无法读取的响应（HTTP " + response.status + "）。"); }
      if (!response.ok || (data && typeof data.error === "string" && !Array.isArray(data.goals))) {
        throw new Error(data && typeof data.error === "string" ? data.error : "请求失败（HTTP " + response.status + "）。");
      }
      try { return validate(data); }
      catch (err) { throw uncertain(err.message); }
    } catch (err) {
      if (err.name === "AbortError") throw uncertain("请求超时。操作可能已到达本地服务，请先刷新状态再试。");
      if (err instanceof TypeError) throw uncertain("无法连接本地 Rust 服务。请检查程序是否仍在运行。");
      throw err;
    } finally { clearTimeout(timeout); }
  }

  function validate(data) {
    if (!data || !["goals", "team", "events", "approvals"].every(k => Array.isArray(data[k]))) {
      throw new Error("本地服务返回的状态格式不兼容。");
    }
    const validId = x => typeof x === "number" && Number.isFinite(x) || typeof x === "string" && x !== "";
    for (const g of data.goals) {
      if (!g || !validId(g.id) || typeof g.title !== "string" || !Array.isArray(g.jobs)) {
        throw new Error("目标状态格式不兼容。");
      }
      for (const j of g.jobs) {
        if (!j || !validId(j.id) || typeof j.title !== "string" || !Array.isArray(j.depends) || !j.depends.every(validId)) {
          throw new Error("任务依赖格式不兼容。");
        }
      }
    }
    if (data.approvals.some(a => !a || !validId(a.id) || typeof a.title !== "string") ||
        data.team.some(m => !m || typeof m.name !== "string") ||
        data.events.some(e => !e || typeof e.message !== "string")) {
      throw new Error("团队、审批或事件记录格式不兼容。");
    }
    return data;
  }

  function current() {
    return snapshot && snapshot.goals.find(g => idKey(g.id) === selected);
  }
  function setConnection(ok) {
    connected = ok;
    const n = $("connection");
    n.className = "connection " + (ok ? "connected" : "offline");
    n.textContent = ok ? "本地服务已连接" : "连接中断";
  }
  function notify(message, error = false) {
    const n = $("notice");
    n.textContent = message || "";
    n.className = "notice" + (error ? " error" : "");
    n.hidden = !message;
    n.setAttribute("role", error ? "alert" : "status");
  }
  function lockControls() {
    $("refresh").disabled = busy;
    $("create-goal").disabled = busy || !connected;
    document.querySelectorAll("[data-mutate]").forEach(el => {
      el.disabled = busy || !connected || el.dataset.fixedDisabled === "true";
    });
  }
  function setBusy(value) { busy = value; lockControls(); }
  function accept(data, preferred = null) {
    snapshot = data;
    if (preferred !== null && data.goals.some(g => idKey(g.id) === idKey(preferred))) {
      selected = idKey(preferred);
    }
    if (!current()) selected = data.goals.length ? idKey(data.goals[data.goals.length - 1].id) : null;
    setConnection(true);
    render();
  }
  async function refresh(silent = false) {
    if (busy) return;
    setBusy(true);
    try {
      accept(await request("/api/state"));
      if (!silent) notify("已刷新工作台状态。");
      else if (connectionFailed) notify("本地连接已恢复，请核对当前操作状态。");
      connectionFailed = false;
    } catch (err) {
      connectionFailed = true;
      setConnection(false);
      notify((snapshot ? "当前显示上一次读取的状态。": "") + err.message, true);
      render();
    } finally { setBusy(false); }
  }
  async function mutate(path, payload, success, after) {
    if (busy || !connected) return;
    setBusy(true);
    try {
      const previous = snapshot;
      const data = await request(path, payload);
      const preferred = after ? after(data, previous) : selected;
      accept(data, preferred);
      notify(success);
    } catch (err) {
      if (err.uncertain) { connectionFailed = true; setConnection(false); }
      notify(err.message + " 可刷新核对服务端状态。", true);
    } finally { setBusy(false); }
  }
  function action(label, cls, handler, disabled = false) {
    const n = dom("button", "btn " + (cls || ""), label);
    n.type = "button";
    n.dataset.mutate = "true";
    if (disabled) n.dataset.fixedDisabled = "true";
    n.disabled = busy || !connected || disabled;
    n.addEventListener("click", handler);
    return n;
  }

  function displayMetrics() {
    const goals = snapshot ? snapshot.goals : [];
    const jobs = goals.flatMap(g => g.jobs);
    const pending = snapshot ? snapshot.approvals.filter(a => needsDecision(a.status)).length : 0;
    const metrics = [
      ["目标", goals.length, "工作项总数"],
      ["执行中任务", jobs.filter(j => isRunning(j.state)).length, "全部目标"],
      ["已完成任务", jobs.filter(j => isDone(j.state)).length, "全部目标"],
      ["待审批", pending, "等待人工决定"]
    ];
    replace($("metrics"), ...metrics.map(([label, number, caption]) =>
      add(dom("article", "metric"), dom("span", "label", label), dom("strong", "number", snapshot ? number : "—"), dom("span", "caption", caption))));
  }
  function displayGoals() {
    const rows = snapshot ? snapshot.goals : [];
    $("goal-count").textContent = snapshot ? rows.length : "—";
    if (!rows.length) { replace($("goal-list"), dom("p", "muted", snapshot ? "暂无目标" : "等待读取本地状态")); return; }
    const nodes = rows.map(g => {
      const n = add(dom("button", "goal-button"), dom("strong", "", g.title), badge(g.status));
      n.type = "button";
      n.dataset.goalId = idKey(g.id);
      if (selected === idKey(g.id)) n.setAttribute("aria-current", "true");
      n.addEventListener("click", () => {
        if (selected === idKey(g.id)) return;
        selected = idKey(g.id);
        render();
        const target = Array.from($("goal-list").querySelectorAll("button")).find(b => b.dataset.goalId === selected);
        if (target) target.focus();
      });
      return n;
    });
    replace($("goal-list"), ...nodes);
  }
  function displayGoal(goal) {
    const section = $("goal-summary");
    if (!goal) {
      replace(section, dom("p", "eyebrow", "CURRENT GOAL"), dom("h2", "", "今天想让团队完成什么？"),
        dom("p", "muted", snapshot ? "从左侧或上方新建目标，然后开始本地演示协作。" : "等待连接本地服务；连接后可新建目标。"));
      return;
    }
    const jobs = goal.jobs;
    const done = jobs.filter(j => isDone(j.state)).length;
    const count = jobs.length;
    const running = isRunning(goal.status);
    const progress = dom("progress", "progress");
    progress.value = done; progress.max = count || 1;
    progress.setAttribute("aria-label", "当前目标任务完成进度");
    const terminal = isDone(goal.status);
    const runnable = String(goal.status).toLowerCase() === "queued";
    const run = action(running ? "演示执行中" : terminal ? "演示已完成" : runnable ? "开始本地演示" : "当前不可运行", "primary", () => {
      mutate("/api/demo/run", { goal_id: goal.id }, "演示运行已提交。");
    }, !runnable);
    const approval = snapshot.approvals.find(a => a.goal_id !== undefined && idKey(a.goal_id) === selected);
    const reviewInfo = approval ? add(dom("p", "muted"), dom("span", "", "验收状态："), badge(approval.status)) : null;
    replace(section, dom("p", "eyebrow", "CURRENT GOAL"),
      add(dom("div", "heading"), dom("h2", "current-title", goal.title), badge(goal.status)),
      dom("p", "muted", "目标 #" + goal.id + " · 本地固定模板，不调用真实模型"),
      add(dom("div", "progress-line"), dom("span", "", "已完成任务"), dom("strong", "", done + " / " + count)),
      progress, reviewInfo, add(dom("div", "actions"), run));
  }

  // Kahn-style layering. Cyclic or missing dependencies remain visible as unresolved
  // rather than presenting a misleading execution order.
  function arrange(jobs) {
    const all = new Map(jobs.map(j => [idKey(j.id), j]));
    const left = jobs.slice(), placed = new Set(), layers = [];
    while (left.length) {
      const layer = left.filter(j => j.depends.every(d => all.has(idKey(d)) && placed.has(idKey(d))));
      if (!layer.length) break;
      layers.push(layer);
      const keys = new Set(layer.map(j => idKey(j.id)));
      for (let i = left.length - 1; i >= 0; i--) if (keys.has(idKey(left[i].id))) left.splice(i, 1);
      keys.forEach(k => placed.add(k));
    }
    return { layers, unresolved: left };
  }
  function taskCard(j, goal) {
    const [_, tone] = stateLabel(j.state);
    const card = dom("article", "job " + tone);
    const dep = j.depends.length ? j.depends.map(id => "#" + id).join("、") : "无";
    add(card, add(dom("div", "job-top"), dom("span", "job-id", "任务 #" + j.id), badge(j.state)),
      dom("h3", "", j.title), add(dom("p", "dependency"), dom("strong", "", "依赖："), dom("span", "", dep)));
    if (j.owner) add(card, dom("p", "dependency", "成员：" + j.owner));
    if (Number.isInteger(j.attempt)) add(card, dom("p", "dependency", "执行次数：" + j.attempt));
    if (j.error) add(card, dom("p", "error-text", j.error));
    if (j.output) {
      const details = add(dom("details"), dom("summary", "", "查看任务产出"), dom("pre", "", j.output));
      const key = idKey(goal.id) + ":" + idKey(j.id);
      details.open = openJobs.has(key);
      details.addEventListener("toggle", () => {
        if (!details.isConnected) return;
        if (details.open) openJobs.add(key); else openJobs.delete(key);
      });
      add(card, details);
    }
    return card;
  }
  function displayWorkflow(goal) {
    const jobs = goal ? goal.jobs : [];
    $("job-count").textContent = jobs.length + " 项任务";
    if (!jobs.length) { replace($("workflow-body"), blank(goal ? "暂无任务。启动本地演示后查看自动派工。" : "选择目标后查看任务与依赖。")); return; }
    const { layers, unresolved } = arrange(jobs);
    const lane = (title, rows) => add(dom("section", "stage"), dom("div", "stage-label", title),
      add(dom("div", "stage-jobs"), ...rows.map(j => taskCard(j, goal))));
    const stages = add(dom("div", "stages"), ...layers.map((layer,i) => lane("阶段 " + (i + 1), layer)));
    if (unresolved.length) add(stages, lane("未解析依赖", unresolved));
    replace($("workflow-body"), dom("p", "muted dag-intro", "按依赖层级排列任务，每张任务卡标出前置任务编号。"), stages,
      unresolved.length ? dom("p", "dag-warning", "部分任务存在缺失、循环或未解析依赖。暂不将它们归入执行顺序。") : null);
  }
  function displayTeam() {
    const rows = snapshot ? snapshot.team : [];
    $("team-count").textContent = snapshot ? rows.length : "—";
    if (!rows.length) { replace($("team-list"), blank(snapshot ? "当前没有成员。" : "等待读取团队状态。")); return; }
    replace($("team-list"), ...rows.map(member => {
      const provider = String(member.provider || "未配置");
      return add(dom("article", "member"), dom("div", "avatar", Array.from(member.name)[0] || "·"),
        add(dom("div", "member-copy"), dom("h3", "", member.name), dom("p", "", member.role || "未设置职责"),
          dom("span", "badge neutral", provider.toLowerCase() === "demo" ? "本地演示" : provider)));
    }));
  }
  function displayApprovals() {
    const rows = snapshot ? snapshot.approvals : [];
    $("approval-count").textContent = snapshot ? rows.filter(a => needsDecision(a.status)).length : "—";
    if (!rows.length) { replace($("approval-list"), blank(snapshot ? "暂无审批记录。" : "等待读取审批状态。")); return; }
    const ordered = rows.slice().sort((a,b) => Number(needsDecision(b.status)) - Number(needsDecision(a.status)));
    replace($("approval-list"), ...ordered.map(approval => {
      const card = add(dom("article", "approval"),
        add(dom("div", "approval-head"), dom("h3", "", approval.title), badge(approval.status)),
        dom("p", "muted", "审批 #" + approval.id));
      if (needsDecision(approval.status)) {
        const choose = decision => mutate("/api/approvals", { id: approval.id, decision }, decision === "approve" ? "审批决定已记录：批准。" : "审批决定已记录：拒绝。");
        const approve = action("批准", "primary", () => choose("approve"));
        const deny = action("拒绝", "danger", () => choose("deny"));
        approve.setAttribute("aria-label", "批准：" + approval.title);
        deny.setAttribute("aria-label", "拒绝：" + approval.title);
        add(card, add(dom("div", "actions"), approve, deny));
      }
      return card;
    }));
  }
  function displayEvents() {
    const rows = snapshot ? snapshot.events : [];
    $("event-count").textContent = rows.length + " 条记录";
    if (!rows.length) { replace($("event-list"), blank(snapshot ? "暂无记录。执行操作后将在这里显示。" : "等待读取事件记录。")); return; }
    const newest = rows.slice().reverse();
    const items = newest.map(e => add(dom("li", "event"),
      dom("span", "event-seq", "#" + (e.seq ?? "—")),
      add(dom("div"), dom("div", "kind", e.kind || "事件"), dom("p", "", e.message))));
    replace($("event-list"), add(dom("ol", "events-list"), ...items));
  }
  function render() {
    // Avoid destroying users' open output panels and keyboard focus during unchanged polls.
    const fingerprint = JSON.stringify([snapshot, selected]);
    if (fingerprint === lastRendered) { lockControls(); return; }
    lastRendered = fingerprint;
    const goal = current();
    displayMetrics(); displayGoals(); displayGoal(goal); displayWorkflow(goal);
    displayTeam(); displayApprovals(); displayEvents(); lockControls();
  }

  $("goal-form").addEventListener("submit", event => {
    event.preventDefault();
    const input = $("goal-title");
    const title = input.value.trim();
    if (!title || !connected || busy) return;
    mutate("/api/goals", { title }, "目标已创建。", (data, previous) => {
      const before = new Set(list(previous && previous.goals).map(g => idKey(g.id)));
      const created = data.goals.find(g => !before.has(idKey(g.id)));
      if (input.value.trim() === title) input.value = "";
      return created ? created.id : selected;
    });
  });
  $("refresh").addEventListener("click", () => refresh());
  render();
  refresh(true);
  // Only refresh while the tab is active. Never re-submit any mutation.
  timer = setInterval(() => { if (!document.hidden && !busy) refresh(true); }, 8000);
  window.addEventListener("pagehide", () => clearInterval(timer), { once: true });
})();
