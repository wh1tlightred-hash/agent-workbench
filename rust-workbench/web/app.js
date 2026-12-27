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
    approved: ["已批准", "done"], denied: ["已拒绝", "failed"], rejected: ["已拒绝", "failed"],
    todo: ["待开始", "neutral"], active: ["进行中", "running"]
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
  let snapshot = null, selected = null, busy = false, connected = false, writing = false;
  let lastRendered = "", timer = null;
  let connectionFailed = false;
  let teamDraft = null, teamBase = null, teamBaseVersion = null, milestoneDraft = null;
  const STEPS = { plan: "计划", work: "执行", review: "复核", summary: "汇总", chat: "问答", revision: "修订" };
  const openJobs = new Set();
  function uncertain(message) { const error = new Error(message); error.uncertain = true; return error; }

  // Use a fixed, small command allowlist. Native mode never sends HTTP requests
  // or falls back to a browser transport when the IPC bridge fails.
  const COMMANDS = Object.freeze({
    "/api/state": "state",
    "/api/goals": "create_goal",
    "/api/demo/run": "run_demo",
    "/api/approvals": "decide_approval",
    "/api/team": "configure_team",
    "/api/milestones": "edit_milestone"
  });
  const native = window.__TAURI__ !== undefined ||
    window.location?.protocol === "tauri:" || window.location?.hostname === "tauri.localhost";
  function serviceError(status, message) {
    const err = new Error(message);
    err.status = status;
    return err;
  }
  function resultError(value) {
    return value && typeof value.error === "string" && Number.isInteger(value.status) &&
      value.status >= 400 && value.status <= 599 ? serviceError(value.status, value.error) : null;
  }
  async function nativeRequest(path, payload) {
    const core = window.__TAURI__?.core;
    if (!core || typeof core.invoke !== "function") throw uncertain("原生 IPC 接口未就绪，请重新打开桌面工作台。");
    let handle;
    try {
      const args = path === "/api/state" ? {} : { payload: JSON.stringify(payload) };
      // The Rust host validates each fixed command and its strictly typed JSON.
      const response = await Promise.race([
        Promise.resolve().then(() => core.invoke(COMMANDS[path], args)),
        new Promise((_, reject) => {
          handle = setTimeout(() => reject(uncertain("本地操作超时，可能仍在执行。请先刷新状态核对结果。")), 15000);
        })
      ]);
      const returned = resultError(response);
      if (returned) throw returned;
      return response;
    } catch (value) {
      const expected = resultError(value);
      if (expected) throw expected;
      if (value instanceof Error && (value.status || value.uncertain)) throw value;
      const message = typeof value === "string" ? value : value?.message;
      throw uncertain("原生 IPC 调用未确认" + (message ? "：" + message : "。") + " 请刷新状态核对。");
    } finally {
      if (handle !== undefined) clearTimeout(handle);
    }
  }
  async function httpRequest(path, payload) {
    // Browser preview talks only to the same-origin local Rust HTTP server.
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
        throw serviceError(response.status, data && typeof data.error === "string" ? data.error : "请求失败（HTTP " + response.status + "）。");
      }
      return data;
    } catch (err) {
      if (err.name === "AbortError") throw uncertain("请求超时。操作可能已到达本地服务，请先刷新状态再试。");
      if (err instanceof TypeError) throw uncertain("无法连接本地 Rust 服务。请检查程序是否仍在运行。");
      throw err;
    } finally { clearTimeout(timeout); }
  }
  async function request(path, payload) {
    if (!Object.prototype.hasOwnProperty.call(COMMANDS, path)) throw new Error("不支持的本地操作。");
    const readOnly = path === "/api/state";
    if (readOnly ? payload !== undefined : !payload || typeof payload !== "object" || Array.isArray(payload)) {
      throw new Error("本地操作参数不正确。");
    }
    const data = await (native ? nativeRequest(path, payload) : httpRequest(path, payload));
    try { return validate(data); }
    catch (err) { throw uncertain(err.message); }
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
    if (data.team_config && (!Array.isArray(data.team_config.members) || data.team_config.members.some(m => !m || typeof m.name !== "string"))) {
      throw new Error("团队配置格式不兼容。");
    }
    if (data.schedule && (!Number.isInteger(data.schedule.version) || !Array.isArray(data.schedule.items) ||
        !Array.isArray(data.schedule.history) || data.schedule.items.some(m => !m || !validId(m.id) || !Array.isArray(m.depends) || typeof m.name !== "string"))) {
      throw new Error("项目计划格式不兼容。");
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
    n.textContent = ok ? (native ? "本地桌面已连接" : "本地服务已连接") : "连接中断";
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
    $("create-goal").disabled = busy || !connected || ($("goal-mode").value === "group" && !$("goal-group").value);
    document.querySelectorAll("[data-mutate]").forEach(el => {
      el.disabled = busy || !connected || el.dataset.fixedDisabled === "true";
    });
    $("edit-team").disabled = busy || !connected || !getTeam();
    $("save-team").disabled = busy || !connected || !teamDraft || teamConflict();
    $("add-milestone").disabled = busy || !connected || !getSchedule() || !!milestoneDraft;
    $("save-milestone").disabled = busy || !connected || !milestoneDraft || milestoneConflict();
    ["team-form", "milestone-form", "goal-form"].forEach(id => {
      $(id).querySelectorAll("input,select,textarea,button:not([data-mutate])").forEach(el => {
        if (el.id !== "create-goal") el.disabled = writing || el.dataset.fixedDisabled === "true";
      });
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
    writing = true;
    setBusy(true);
    try {
      const previous = snapshot;
      const data = await request(path, payload);
      const preferred = after ? after(data, previous) : selected;
      accept(data, preferred);
      notify(success);
    } catch (err) {
      if (err.uncertain) { connectionFailed = true; setConnection(false); }
      if (err.status === 409) {
        connectionFailed = true;
        setConnection(false);
      }
      notify(err.message + " 可刷新核对服务端状态。", true);
    } finally { writing = false; setBusy(false); }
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
    const mode = goal.dispatch_mode ?? goal.dispatchMode ?? goal.mode;
    const captured = goal.team_snapshot ?? goal.teamSnapshot;
    const dispatch = mode ? dom("p", "muted", "派工方式：" + ({ leader: "负责人本地规则派工", all: "全队执行", group: "指定小组 · " + (goal.group || "—") }[mode] || String(mode))) : null;
    const teamInfo = captured ? dom("p", "muted", "保存的团队：" + (captured.name || "—") + " · " + list(captured.members).length + " 人 · 并发 " + (captured.parallelism ?? "—") + " · 负责人 " + (captured.lead || "—")) : null;
    replace(section, dom("p", "eyebrow", "CURRENT GOAL"),
      add(dom("div", "heading"), dom("h2", "current-title", goal.title), badge(goal.status)),
      dom("p", "muted", "目标 #" + goal.id + " · 本地固定模板，不调用真实模型"),
      add(dom("div", "progress-line"), dom("span", "", "已完成任务"), dom("strong", "", done + " / " + count)),
      progress, dispatch, teamInfo, reviewInfo, add(dom("div", "actions"), run));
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
    add(card, add(dom("div", "job-top"), dom("span", "job-id", "任务 #" + j.id + (j.step ? " · " + (Object.hasOwn(STEPS, j.step) ? STEPS[j.step] : j.step) : "")), badge(j.state)),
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
  const getTeam = () => snapshot && snapshot.team_config;
  const getSchedule = () => snapshot && snapshot.schedule;
  const copyMember = m => ({
    name: String(m.name ?? ""), role: String(m.role ?? ""), prompt: String(m.prompt ?? ""),
    provider: "demo", model: "", readBrief: false, reviewer: String(m.reviewer ?? ""), group: String(m.group ?? "")
  });
  function copyTeam(c) {
    return { name: String(c.name ?? ""), lead: String(c.lead ?? ""), members: list(c.members).map(copyMember), parallelism: Number(c.parallelism ?? 2) };
  }
  const teamSignature = t => JSON.stringify(copyTeam(t));
  const teamVersion = () => Number.isInteger(snapshot?.team_version) ? snapshot.team_version : null;
  const teamConflict = () => !!teamDraft && (!getTeam() || teamSignature(getTeam()) !== teamBase ||
    (teamBaseVersion !== null && teamVersion() !== teamBaseVersion));
  const milestoneConflict = () => !!milestoneDraft && (!getSchedule() || getSchedule().version !== milestoneDraft.version);

  function option(value, label) {
    const n = dom("option", "", label);
    n.value = String(value);
    return n;
  }
  function fillSelect(select, choices, value) {
    replace(select, ...choices.map(([v, label]) => option(v, label)));
    select.value = String(value ?? "");
    if (select.value === "" && choices.length && !choices.some(([v]) => String(v) === "")) {
      select.value = String(choices[0][0]);
    }
  }
  function groupControls() {
    const members = list(getTeam()?.members);
    const groups = Array.from(new Set(members.map(m => m.group).filter(g => typeof g === "string" && g.trim())));
    const group = $("goal-group"), previous = group.value;
    const key = JSON.stringify(groups);
    if (key !== group.dataset.groups) {
      group.dataset.groups = key;
      fillSelect(group, [["", groups.length ? "请选择小组" : "尚无已保存小组"], ...groups.map(g => [g,g])], previous);
    }
    const show = $("goal-mode").value === "group";
    $("goal-group-label").hidden = !show;
    group.hidden = !show;
    group.required = show;
  }
  function editableField(label, value, max, onInput, textarea = false) {
    const input = dom(textarea ? "textarea" : "input");
    if (textarea) input.rows = 3;
    else { input.type = "text"; input.autocomplete = "off"; }
    input.maxLength = max; input.value = value;
    input.addEventListener("input", () => onInput(input.value));
    return { input, field: add(dom("label", textarea ? "span-all" : ""), dom("span","",label), input) };
  }
  function teamWarning() {
    const note = $("team-form-note");
    note.textContent = teamConflict() ? "另一窗口已更改团队。草稿仍保留；请确认后重新读取已保存配置，避免覆盖。" : "每队最多 64 人，成员名不能重复、含空格或 @；复核者不能为本人。";
    note.classList.toggle("conflict", teamConflict());
  }
  function refreshTeamChoices() {
    if (!teamDraft) return;
    const members = teamDraft.members.map(m => m.name.trim()).filter(Boolean);
    const names = Array.from(new Set(members));
    const lead = $("team-lead");
    const leadOptions = names.map(n => [n,n]);
    if (teamDraft.lead && !names.includes(teamDraft.lead)) leadOptions.unshift([teamDraft.lead, teamDraft.lead + "（名称不匹配）"]);
    fillSelect(lead, [["","请选择负责人"], ...leadOptions], teamDraft.lead);
    $("member-editor-list").querySelectorAll("[data-reviewer-index]").forEach(select => {
      const index = Number(select.dataset.reviewerIndex), m = teamDraft.members[index];
      const choices = names.filter(n => n !== m.name).map(n => [n,n]);
      if (m.reviewer && !choices.some(([n]) => n === m.reviewer)) choices.unshift([m.reviewer, m.reviewer + "（不可用，请调整）"]);
      fillSelect(select, [["","不指定复核者"], ...choices], m.reviewer);
    });
    $("member-draft-count").textContent = teamDraft.members.length + " / 64";
    $("add-member").dataset.fixedDisabled = String(teamDraft.members.length >= 64);
    teamWarning();
  }
  function renderTeamMembers() {
    if (!teamDraft) return;
    replace($("member-editor-list"), ...teamDraft.members.map((m,i) => {
      const card = dom("article", "edit-member");
      const remove = dom("button","btn compact danger","移除此成员");
      remove.type = "button"; remove.dataset.fixedDisabled = String(teamDraft.members.length <= 1);
      remove.addEventListener("click", () => {
        if (teamDraft.members.length <= 1 || writing) return;
        const name = m.name;
        teamDraft.members.splice(i,1);
        if (!teamDraft.members.some(x => x.name === name)) {
          if (teamDraft.lead === name) teamDraft.lead = teamDraft.members[0].name;
          teamDraft.members.forEach(x => { if (x.reviewer === name) x.reviewer = ""; });
        }
        renderTeamMembers();
      });
      const name = editableField("名称", m.name, 20, v => { m.name = v; });
      name.input.required = true;
      let originalName = m.name;
      name.input.addEventListener("change", () => {
        if (originalName && originalName !== m.name && !teamDraft.members.some(x => x !== m && x.name === originalName)) {
          if (teamDraft.lead === originalName) teamDraft.lead = m.name;
          teamDraft.members.forEach(x => { if (x.reviewer === originalName) x.reviewer = m.name; });
        }
        originalName = m.name;
        refreshTeamChoices();
      });
      const role = editableField("职责（选填）", m.role, 100, v => { m.role = v; });
      const group = editableField("小组（选填）", m.group, 24, v => { m.group = v; });
      const prompt = editableField("提示词（选填）", m.prompt, 3000, v => { m.prompt = v; }, true);
      const reviewer = dom("select");
      reviewer.dataset.reviewerIndex = i;
      reviewer.setAttribute("aria-label", "复核者");
      reviewer.addEventListener("change", () => { m.reviewer = reviewer.value; });
      add(card, add(dom("div","edit-member-heading"), dom("h3","","成员 " + (i+1)), remove),
        add(dom("div","fields member-fields"), name.field, role.field, group.field,
          add(dom("label"),dom("span","","复核者"), reviewer), prompt.field),
        dom("p","muted","模型调用：本地 Demo · 不读取资料"));
      return card;
    }));
    refreshTeamChoices(); lockControls();
  }
  function loadTeamDraft() {
    const c = getTeam();
    if (!c) return;
    teamDraft = copyTeam(c);
    teamBase = teamSignature(c);
    teamBaseVersion = teamVersion();
    $("team-name").value = teamDraft.name;
    $("team-parallelism").value = String(teamDraft.parallelism);
    renderTeamMembers();
  }
  function showTeamEditor() {
    if (!teamDraft) loadTeamDraft();
    if (!teamDraft) return;
    $("team-editor").hidden = false;
    $("team-editor-title").focus();
    teamWarning();
  }
  function teamPayload() {
    if (!teamDraft) throw new Error("请先读取团队配置。");
    const value = copyTeam(teamDraft);
    value.name = value.name.trim();
    if (!value.name || value.name.length > 40 || !Number.isInteger(value.parallelism) || value.parallelism < 1 || value.parallelism > 8) throw new Error("请填写团队名称与 1–8 的并发数。");
    if (value.members.length < 1 || value.members.length > 64) throw new Error("每队需要 1–64 名成员。");
    const names = new Set(), folded = new Set();
    for (const m of value.members) {
      if (!m.name || m.name.length > 20 || /[\s@\u0000-\u001f\u007f]/u.test(m.name)) throw new Error("成员名称长度 1–20，不得包含空格、@ 或控制字符。");
      if (folded.has(m.name.toUpperCase())) throw new Error("成员名称不能重复：" + m.name);
      folded.add(m.name.toUpperCase()); names.add(m.name);
      m.group = m.group.trim();
    }
    if (!names.has(value.lead)) throw new Error("请从已填写成员中选择负责人。");
    for (const m of value.members) {
      if (m.reviewer && (m.reviewer === m.name || !names.has(m.reviewer))) throw new Error("请调整 " + m.name + " 的复核者。");
    }
    return value;
  }

  function displayTeam() {
    const cfg = getTeam();
    const rows = cfg ? cfg.members : snapshot ? snapshot.team : [];
    $("team-count").textContent = snapshot ? rows.length : "—";
    $("team-summary").textContent = cfg ? cfg.name + " · 负责人 " + cfg.lead + " · 并发 " + cfg.parallelism : "";
    if (!rows.length) { replace($("team-list"), blank(snapshot ? "当前没有成员。" : "等待读取团队状态。")); return; }
    replace($("team-list"), ...rows.map(member => {
      const provider = String(member.provider || "未配置");
      return add(dom("article", "member"), dom("div", "avatar", Array.from(member.name)[0] || "·"),
        add(dom("div", "member-copy"), dom("h3", "", member.name), dom("p", "", member.role || "未设置职责"),
          member.group ? dom("p", "", "小组：" + member.group) : null,
          member.reviewer ? dom("p", "", "复核：" + member.reviewer) : null,
          dom("span", "badge neutral", provider.toLowerCase() === "demo" ? "本地演示" : provider)));
    }));
  }

  function openMilestone(item = null) {
    if (milestoneDraft || writing || !getSchedule()) return;
    milestoneDraft = { id: item?.id ?? 0, version: getSchedule().version };
    $("milestone-editor-title").textContent = item ? "编辑里程碑 #" + item.id : "新建里程碑";
    $("ms-name").value = item?.name ?? "";
    $("ms-owner").value = item?.owner ?? "";
    $("ms-due").value = item?.due ?? "";
    $("ms-state").value = item?.state ?? "todo";
    $("ms-evidence").value = item?.evidence ?? "";
    $("ms-blocker").value = item?.blocker ?? "";
    fillSelect($("ms-goal"), [["","无关联目标"], ...snapshot.goals.map(g => [String(g.id), "#" + g.id + " " + g.title])], item?.goalId ?? "");
    const included = new Set(list(item?.depends).map(String));
    const available = getSchedule().items.filter(m => m.id !== item?.id);
    replace($("ms-deps"), ...available.map(m => {
      const cb = dom("input"); cb.type = "checkbox"; cb.value = String(m.id); cb.checked = included.has(String(m.id));
      return add(dom("label","dependency-choice"), cb, dom("span","", "#" + m.id + " " + m.name));
    }));
    if (!available.length) replace($("ms-deps"), dom("p","muted","没有其他里程碑。"));
    $("milestone-editor").hidden = false;
    displayMilestones(); milestoneWarning(); lockControls();
    $("milestone-editor-title").focus();
  }
  function closeMilestone() {
    milestoneDraft = null;
    $("milestone-editor").hidden = true;
    displayMilestones(); lockControls();
  }
  function milestoneWarning() {
    const note = $("milestone-form-note");
    const conflict = milestoneConflict();
    note.textContent = conflict ? "计划版本已改变。草稿仍保留，请核对最新计划；关闭并重新编辑可基于最新版本提交。" :
      "完成时需要具体验收依据；阻塞时需要原因。系统检查依赖环和前置事项，并记录改期影响。";
    note.classList.toggle("conflict",conflict);
  }
  function milestonePayload() {
    if (!milestoneDraft || milestoneConflict()) throw new Error("计划版本已改变，请核对后重新编辑。");
    const value = id => $(id).value.trim();
    const state = value("ms-state"), name = value("ms-name"), evidence = value("ms-evidence"), blocker = value("ms-blocker");
    if (!name) throw new Error("请填写里程碑名称。");
    if (state === "done" && ["","待确认","无","-"].includes(evidence)) throw new Error("完成时请填写具体验收依据。");
    if (state === "blocked" && !blocker) throw new Error("请填写阻塞原因。");
    return { expected_version: milestoneDraft.version, action:"upsert", item: {
      id:milestoneDraft.id, name, owner:value("ms-owner"), due:value("ms-due"), state, evidence, blocker,
      depends:Array.from($("ms-deps").querySelectorAll("input:checked"), cb => Number(cb.value)),
      goalId:value("ms-goal"), sourceJob:0, sourceRow:0, recheck:false
    }};
  }
  function displayMilestones() {
    const s = getSchedule();
    if (!s) {
      $("schedule-summary").textContent = "当前服务尚未提供项目计划。";
      replace($("milestone-list"), blank("无法读取计划。")); replace($("schedule-history-list"));
      return;
    }
    $("schedule-summary").textContent = s.items.length + " 项 · " + s.items.filter(m=>m.state==="done").length + " 已完成 · 版本 " + s.version;
    const byId = new Map(s.items.map(m => [String(m.id),m.name]));
    replace($("milestone-list"), ...s.items.map(m => {
      const edit = action("编辑", "", () => openMilestone(m), !!milestoneDraft || !!m.sourceJob);
      const remove = action("移除", "danger", () => {
        if (!window.confirm("移除里程碑「" + m.name + "」？")) return;
        mutate("/api/milestones",{ expected_version:s.version, action:"remove", id:m.id },"里程碑已移除。");
      }, !!milestoneDraft);
      const details = [
        "负责人：" + (m.owner || "未指定"),
        "截止：" + (m.due || "未指定"),
        "前置：" + (list(m.depends).map(id => "#" + id + " " + (byId.get(String(id)) || "未知")).join("；") || "无"),
        m.goalId ? "关联目标 #" + m.goalId : ""
      ].filter(Boolean);
      return add(dom("article","milestone"),
        add(dom("div","milestone-heading"),dom("h3","","#" + m.id + " " + m.name),
          add(dom("div","milestone-badges"),badge(m.state),m.recheck ? dom("span","badge pending","需要复核") : null)),
        add(dom("div","milestone-meta"), ...details.map(t => dom("span","",t))),
        m.evidence ? dom("p","milestone-detail","验收依据：" + m.evidence) : null,
        m.blocker ? dom("p","milestone-detail","阻塞原因：" + m.blocker) : null,
        m.sourceJob ? dom("p","muted","来源资料关联项；本地手动编辑不可用。") : null,
        add(dom("div","actions"),edit,remove));
    }));
    if (!s.items.length) replace($("milestone-list"),blank("还没有里程碑。可新建事项、设置负责人和前置依赖。"));
    const history = s.history.slice().reverse();
    replace($("schedule-history-list"), ...history.map(h => add(dom("article","history-row"),dom("span","muted","#" + h.id),dom("p","",h.description || ""))));
    if (!history.length) replace($("schedule-history-list"),dom("p","muted","暂无变更。"));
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
    groupControls();
    displayTeam(); displayMilestones(); displayApprovals(); displayEvents();
    if (teamDraft) teamWarning();
    if (milestoneDraft) milestoneWarning();
    lockControls();
  }

  $("goal-form").addEventListener("submit", event => {
    event.preventDefault();
    const input = $("goal-title");
    const title = input.value.trim();
    if (!title || !connected || busy) return;
    const mode = $("goal-mode").value;
    const group = $("goal-group").value;
    if (mode === "group" && !group) { notify("请选择已保存的小组。", true); return; }
    const payload = getTeam() ? { title, mode, ...(mode === "group" ? { group } : {}) } : { title };
    mutate("/api/goals", payload, "目标已创建。", (data, previous) => {
      const before = new Set(list(previous && previous.goals).map(g => idKey(g.id)));
      const created = data.goals.find(g => !before.has(idKey(g.id)));
      if (input.value.trim() === title) input.value = "";
      return created ? created.id : selected;
    });
  });
  $("goal-mode").addEventListener("change", () => { groupControls(); lockControls(); });
  $("goal-group").addEventListener("change", lockControls);
  $("edit-team").addEventListener("click", showTeamEditor);
  $("team-name").addEventListener("input", () => { if (teamDraft) teamDraft.name = $("team-name").value; });
  $("team-lead").addEventListener("change", () => { if (teamDraft) teamDraft.lead = $("team-lead").value; });
  $("team-parallelism").addEventListener("input", () => { if (teamDraft) teamDraft.parallelism = Number($("team-parallelism").value); });
  $("add-member").addEventListener("click", () => {
    if (!teamDraft || teamDraft.members.length >= 64 || writing) return;
    let n = 1;
    const names = new Set(teamDraft.members.map(m => m.name));
    while (names.has("成员" + String(n).padStart(2,"0"))) n++;
    teamDraft.members.push(copyMember({ name: "成员" + String(n).padStart(2,"0") }));
    renderTeamMembers();
  });
  $("close-team").addEventListener("click", () => {
    if (!writing) { $("team-editor").hidden = true; $("edit-team").focus(); }
  });
  $("reset-team").addEventListener("click", () => {
    if (writing) return;
    if (teamDraft && JSON.stringify(teamDraft) !== teamBase && !window.confirm("放弃当前未保存的团队草稿，重新读取已保存配置？")) return;
    if (connected) { loadTeamDraft(); teamWarning(); }
  });
  $("team-form").addEventListener("submit", event => {
    event.preventDefault();
    if (!connected || busy || !teamDraft) return;
    if (teamConflict()) { notify("团队配置已改变，请先核对。", true); return; }
    let team;
    try { team = teamPayload(); }
    catch (err) { notify(err.message, true); return; }
    const payload = {team, ...(teamBaseVersion !== null ? {expected_version:teamBaseVersion} : {})};
    mutate("/api/team", payload, "团队已保存，新建目标将使用新的配置。", () => {
      teamDraft = null; teamBase = null; teamBaseVersion = null;
      $("team-editor").hidden = true;
      return selected;
    });
  });
  $("add-milestone").addEventListener("click", () => openMilestone());
  $("close-milestone").addEventListener("click", () => {
    if (!writing && milestoneDraft && window.confirm("关闭编辑并放弃当前里程碑草稿？")) closeMilestone();
  });
  $("milestone-form").addEventListener("submit", event => {
    event.preventDefault();
    if (!connected || busy || !milestoneDraft) return;
    let payload;
    try { payload = milestonePayload(); }
    catch (err) { notify(err.message,true); return; }
    mutate("/api/milestones", payload, "里程碑已保存。", () => {
      closeMilestone(); return selected;
    });
  });
  $("refresh").addEventListener("click", () => refresh());
  render();
  refresh(true);
  // Only refresh while the tab is active. Never re-submit any mutation.
  timer = setInterval(() => { if (!document.hidden && !busy) refresh(true); }, 8000);
  window.addEventListener("pagehide", () => clearInterval(timer), { once: true });
})();
