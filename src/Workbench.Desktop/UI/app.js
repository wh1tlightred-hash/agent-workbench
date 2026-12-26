'use strict';
const $ = s => document.querySelector(s);
const esc = v => String(v ?? '').replace(/[&<>"']/g, c => ({'&':'&amp;', '<':'&lt;', '>':'&gt;', '"':'&quot;', "'":'&#39;'}[c]));
const brand = `<!--LOGO-->`;
const paths = {
  home:'M3 4h7v7H3zM14 4h7v4h-7zM14 12h7v8h-7zM3 15h7v5H3z',
  people:'M16 20v-2a5 5 0 0 0-5-5H8a5 5 0 0 0-5 5v2M13.5 7a4 4 0 1 1-8 0 4 4 0 1 1 8 0M17 4a4 4 0 0 1 0 7M18 14q4 1 4 6',
  folder:'M3 18V6q0-2 2-2h5l3 3h6q2 0 2 2v9q0 2-2 2H5q-2 0-2-2z',
  gear:'M4 6h5m6 0h5M4 18h9m5 0h2M4 12h1m6 0h9 M9 6a2.5 2.5 0 1 0 5 0 2.5 2.5 0 1 0-5 0M5 12a2.5 2.5 0 1 0 5 0 2.5 2.5 0 1 0-5 0M13 18a2.5 2.5 0 1 0 5 0 2.5 2.5 0 1 0-5 0',
  arrow:'M5 12h14m-6-6 6 6-6 6', up:'M12 20V4m-7 7 7-7 7 7',plus:'M5 12h14M12 5v14',
  down:'m7 10 5 5 5-5', next:'m10 7 5 5-5 5', check:'m5 12 4 4 10-10',
  screen:'M3 4h18v14H3zM9 21h6m-3-3v3M7 8h6', pin:'M3 4h18v16H3zM11 11h7v6h-7z',
  file:'M5 3h10l4 4v14H5zM14 3v5h5M8 12h8M8 16h5',
  paperclip:'m10 13 6-6a2.2 2.2 0 0 1 3 3l-9 9a4.4 4.4 0 0 1-6-6L14 3a6 6 0 0 1 8 8L12 21',
  flag:'M5 22V4c5-5 9 5 15 0v10c-7 5-10-5-15 0', code:'m7 7-5 5 5 5M17 7l5 5-5 5M14 4l-4 16',
  clock:'M21 12a9 9 0 1 1-18 0 9 9 0 0 1 18 0M12 7v5l3 2',
  chat:'M20 14a4 4 0 0 1-4 4H9l-5 3v-6q-1-1-1-3V8a4 4 0 0 1 4-4h9a4 4 0 0 1 4 4zM8 9h8m-8 4h5',
  edit:'M4 20l5-1L21 7l-4-4L5 15zM14 6l4 4', close:'M5 5l14 14M5 19 19 5',
  trash:'M4 6h16M9 6V3h6v3M6 6l1 15h10l1-15M10 10v7m4-7v7',
  done:'m5 11 5 5 9-10', copy:'M8 8h12v13H8zM4 17V3h12',
  exit:'M10 4H4v16h6m-1-8h12m-5-5 5 5-5 5',pause:'M8 5v14m8-14v14',
  play:'m7 4 12 8-12 8Z', shield:'m12 3 8 3v6q-1 6-8 9-7-3-8-9V6zm-3 9 2 2 4-4',
  cube:'M3 7l9-5 9 5v10l-9 5-9-5zM3 7l9 5 9-5m-9 5v10',search:'M17 10a7 7 0 1 1-14 0 7 7 0 1 1 14 0m-2 5 6 6'
};
const icon = (name, size=17) => `<svg width="${size}" height="${size}" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.75" stroke-linejoin="round" stroke-linecap="round" aria-hidden="true"><path d="${paths[name]}"/></svg>`;
const providerNames = {demo:'本地演示',codex:'Codex CLI',claude:'Claude Code',api:'OpenAI 兼容 API'};
const stateNames = {queued:'待执行',running:'执行中',done:'已完成',failed:'失败',stopped:'已停止'};
const stepNames = {plan:'分工',work:'执行',review:'复核',summary:'汇总',revision:'修订',chat:'对话'};
const examples = [
  ['flag','项目排期','为试点项目制定交付计划，标出关键依赖和延期风险。','按里程碑列明负责人、时间范围、依赖和验收依据。'],
  ['code','软件方案','为一个支持离线使用的任务管理应用设计首版技术方案。','给出功能边界、数据结构、开发顺序和测试清单。'],
  ['file','资料总结','整理我提供的会议纪要，提取已确定的决策、风险和行动项。','每项结论附依据，负责人或日期不明确时标为待确认。']
];
function face(i, size=44) {
  const [bg,ink,top] = [['#e1e6ff','#5356c9','#868cf2'],['#cff1e9','#117c70','#46bcaa'],
    ['#ffe8d1','#bf5b28','#fb9e59'],['#f3dcff','#8d4eca','#b88fd9'],['#d9edff','#357fc1','#86b7e4']][Math.max(0,i)%5];
  const kind = Math.abs(i)%3;
  return `<svg class="face" width="${size}" height="${size}" viewBox="0 0 56 56" aria-hidden="true">
    <rect fill="${bg}" width="56" height="56" rx="18"/>
    <g stroke="${ink}" stroke-width="2.4" fill="none" stroke-linecap="round">
    ${kind===1 ? '<path d="M18 23l-4-9m24 9 4-9"/>' : '<path d="M28 21v-7"/><circle cx="28" cy="12" r="2" fill="'+ink+'"/>'}
    </g><rect x="9" y="27" width="38" height="10" rx="4" fill="${ink}"/>
    <rect x="12" y="18" width="32" height="26" rx="${kind===2?8:12}" fill="${top}"/>
    <rect x="14" y="19" width="28" height="21" rx="10" fill="white"/>
    <g fill="${ink}">${kind===1?`<path d="M20 31q3-6 6 0m4 0q3-6 6 0" fill="none" stroke="${ink}" stroke-width="2.4" stroke-linecap="round"/>`:
      '<rect x="21" y="26" width="4" height="7" rx="2"/><rect x="31" y="26" width="4" height="7" rx="2"/>'}</g></svg>`;
}
let projects=[], pid, gid, view='home', tab='board', editor, memberIndex=0, dirty=false, toastTimer, settingsEdited=false;
let composer={text:'',criteria:'',brief:''}, chatDraft='', chatTarget='', openField='';
const project = () => projects.find(p=>p.id===pid);
const goal = () => project()?.goals.find(g=>g.id===gid);
const result = g => g.jobs.findLast(j=>['summary','revision'].includes(j.step));
const status = g => g.accepted ? ['accepted','已验收'] : g.paused ? ['queued','已暂停'] :
  g.jobs.some(j=>j.step!=='chat'&&['failed','stopped'].includes(j.state)) ? ['failed','需处理'] :
  result(g)?.state==='done' ? ['review','待验收'] : ['running','执行中'];
const pill = ([key,label])=>`<span class="pill ${key}"><i></i>${esc(label)}</span>`;
const btn = (act,caption,ico='',cls='',data='')=>`<button type="button" data-do="${act}" class="${cls}" ${data}>${ico?icon(ico):''}${caption}</button>`;
const opt=(value,label,current)=>`<option value="${esc(value)}" ${current===value?'selected':''}>${esc(label)}</option>`;
const send=(action,data={})=>window.chrome.webview.postMessage({action,projectId:pid,goalId:gid,...data});
function toast(text,err=false) {
  if(!text)return;
  clearTimeout(toastTimer);
  $('#toast').textContent=text;
  $('#toast').className=err?'visible error':'visible';
  toastTimer=setTimeout(()=>$('#toast').className='',4000);
}
function navigate(page, id, g, forced=false) {
  if(!forced && (dirty||settingsEdited) && !confirm('离开会丢失尚未保存的设置，继续吗？'))return;
  if(id && id!==pid){pid=id;composer={text:'',criteria:'',brief:''};openField=''}
  if(g!==gid){chatDraft='';chatTarget=''}
  $('#toast').className='';gid=g; view=page;tab='board';dirty=false;settingsEdited=false;
  if(page==='team'){editor=structuredClone(project().team);memberIndex=0}
  render(true);
  $('#content').scrollTop=0;
}
function update(data) {
  if(data.saved){$('#modal').close();toast('已保存到本机');return}
  if(data.actions){editRows(data.actions);return}
  if(data.clips){if(data.project===pid && view==='home')selectClips(data.clips);return}
  if(data.openProject){navigate(data.openGoal?'goal':'home',data.openProject,data.openGoal);return}
  projects=data.projects;
  if(!project())pid=projects[0].id;
  if(data.error){toast(data.error,true);render(false);return}
  if(data.focusProject){
    if($('#modal').open)$('#modal').close();
    if(data.focusGoal){composer={text:'',criteria:'',brief:''};openField=''}
    navigate(data.focusGoal?'goal':'home',data.focusProject,data.focusGoal,true);
  }else if(data.notice && view==='team'){
    dirty=false;navigate('home',pid,null,true);
  }else if(data.notice && view==='settings'){
    settingsEdited=false;render(true);
  }else render(false);
  toast(data.notice);
}
function render(force) {
  const p=project();
  if(!p)return;
  const nav=(v,name,ico)=>btn(v,name,ico,'nav '+(view===v?'active':''));
  $('#sidebar').innerHTML=`<div class="logo">${brand}<b>Workbench</b></div>
    <button class="switch" data-do="projects"><span class="swIcon">${icon('folder',16)}</span><b>${esc(p.name)}</b>${icon('down',15)}</button>
    <div class="navs">${nav('home','工作台','home')}${nav('team','团队管理','people')}${nav('settings','连接与权限','gear')}</div>
    <div class="minor">近期目标 ${btn('newGoal','','plus','flat','title="新建目标"')}</div>
    <div id="recent">${p.goals.map(g=>btn('open',`<i class="dot ${status(g)[0]}"></i><span>${esc(g.title)}</span>`,'','nav recent '+(g.id===gid?'active':''),`data-id="${g.id}" title="${esc(g.title)}"`)).join('')||'<small>暂无进行中的目标</small>'}</div>
    <div class="foot">${icon('screen',19)}<div>本地工作区<small>数据保存在本机</small></div>${btn('quit','','exit','flat','title="退出工作台"')}</div>`;
  const title=({home:'工作台',team:'团队管理',settings:'连接与权限',goal:'目标详情'})[view];
  const team=goal()?.team??p.team;
  $('#header').innerHTML=`<div class="crumb">${icon('folder',16)}<span>${esc(p.name)}</span>${icon('next',14)}<b>${title}</b></div>
    <div class="row">${team.members.every(m=>m.provider==='demo')?pill(['demo','离线演示']):pill(['done','已配置模型'])}
    ${btn('island','悬浮窗','pin','outline')}</div>`;
  const box=$('#content'), old=box.scrollTop;
  if(view==='goal'&&goal())showGoal();
  else if(view==='home'){
    if(force||!$('#goalText'))home();
    $('#records').innerHTML=recentRows();
  }else if(force&&view==='team')teamView();
  else if(force&&view==='settings')settings();
  if(!force)box.scrollTop=old;
}
function recentRows(){
  return project().goals.slice(0,5).map(g=>{
    let jobs=g.jobs.filter(j=>j.step!=='chat');
    return `<button class="record" data-do="open" data-id="${g.id}">${icon('flag')}<strong>${esc(g.title)}</strong><span>${jobs.filter(j=>j.state==='done').length} / ${jobs.length} 步</span>${pill(status(g))}${icon('next')}</button>`;
  }).join('') || `<div class="emptyLine">${icon('clock',20)}开始协作后，可在这里继续查看进度和成果。</div>`;
}
function home(){
  const t=project().team;
  $('#content').innerHTML=`<div class="page welcome">
    <h1>今天想让团队完成什么？</h1>
    <div class="glow"><div class="composer">
      <textarea maxlength="1000" id="goalText" placeholder="描述一个目标，负责人会安排团队分工…" aria-label="目标描述">${esc(composer.text)}</textarea>
      <div id="extra" hidden><label></label><textarea id="extraText"></textarea></div>
      <div class="spread"><div class="row">
        ${btn('import','导入资料','paperclip','soft')}${btn('brief','片段','file','soft')}${btn('criteria','验收标准','flag','soft')}
      </div><div class="row"><kbd>Ctrl ↵</kbd>${btn('start','开始协作'+icon('arrow'),'','primary')}</div></div>
    </div></div>
    <div class="examples"><span>快速开始</span>${examples.map(([ic,title],i)=>btn('example',title,ic,'tiny',`data-i="${i}"`)).join('')}</div>
    <div class="sectionHead"><h2>${esc(t.name)} <span class="count">${t.members.length}</span></h2>${btn('team','编辑团队','edit','flat')}</div>
    <div class="members">${t.members.map((m,i)=>`<button class="card" data-do="member" data-i="${i}">
       <div class="who">${face(i,46)}<div><b>${esc(m.name)} ${m.name===t.lead?'<em>负责人</em>':''}</b><small>${esc(m.role)}</small></div></div>
       <div class="meta">${icon('cube',15)}<span>${esc(m.model||providerNames[m.provider])}</span>${icon('next',15)}</div></button>`).join('')}
    </div>
    <div class="sectionHead"><h2>最近目标</h2>${btn('newGoal','新建目标','plus','flat')}</div><div id="records"></div>
  </div>`;
  renderExtra();
}
function renderExtra(){
  for(const k of ['criteria','brief'])$('[data-do="'+k+'"]').classList.toggle('enabled',!!composer[k]||openField===k);
  $('#extra').hidden=!openField;
  if(!openField)return;
  const ref=openField==='brief';
  $('#extra label').textContent=ref?'粘贴必要的原文，只有获准的成员可读取。请勿包含密钥。':'完成后，你会依据什么判断成果合格？';
  $('#extraText').maxLength=ref?12000:2000;
  $('#extraText').value=composer[openField];
  $('#extraText').focus();
}
function teamView(){
  const t=editor, m=t.members[memberIndex];
  const input=(field,label,val,max)=>`<label>${label}<input data-k="${field}" maxlength="${max}" value="${esc(val)}"></label>`;
  $('#content').innerHTML=`<div class="page">
    <div class="spread"><h1>团队管理</h1>${btn('saveTeam','保存团队','check','primary')}</div>
    <p class="subtitle">成员配置应用于新目标。进行中的目标会保留原来的分工。</p>
    <div class="grid two">
      ${input('team','团队名称',t.name,40)}
      <label>负责人<select id="lead">${t.members.map((u,i)=>opt(i,u.name,t.members.findIndex(a=>a.name===t.lead))).join('')}</select></label>
    </div>
    <div class="editor">
      <div class="roster"><div class="spread"><h3>成员 · ${t.members.length}</h3>${btn('add','','plus','outline','title="添加成员"')}</div>
      ${t.members.map((a,i)=>`<button class="person ${i===memberIndex?'active':''}" data-do="pick" data-i="${i}">${face(i,34)}<b>${esc(a.name)}</b></button>`).join('')}
      ${btn('add','添加成员','plus','soft add')}</div>
      <div class="profile">
        <div class="spread"><div class="who">${face(memberIndex,42)}<b>成员设置</b></div>${btn('remove','移除成员','trash','flat danger',t.members.length===1?'disabled':'')}</div>
        <div class="grid two">
          ${input('name','成员名称',m.name,20)}${input('role','职责',m.role,100)}
        </div>
        <label>提示词<textarea data-k="prompt" rows="3" maxlength="3000" placeholder="描述该成员的工作方法和交付要求">${esc(m.prompt)}</textarea></label>
        <div class="grid two"><label>连接方式<select data-k="provider">${Object.entries(providerNames).map(([k,v])=>opt(k,v,m.provider)).join('')}</select></label>
          <label>模型<input data-k="model" maxlength="150" placeholder="API 必填，CLI 可留空" value="${esc(m.model)}" ${m.provider==='demo'?'disabled':''}></label>
        </div>
        <div class="grid two"><label>成果交给谁复核<select data-k="reviewer">${opt('','无需复核',m.reviewer)}
        ${t.members.filter(a=>a!==m).map(u=>opt(u.name,u.name,m.reviewer)).join('')}</select></label>
        <label class="check"><input type="checkbox" data-k="readBrief" ${m.readBrief?'checked':''}>允许读取资料片段</label></div>
        <small>成员可参与派工、问答和复核。此版本只生成文本，不授予文件写入或命令执行工具。</small>
      </div>
    </div>
  </div>`;
}
function settings(){
  const p=project();
  $('#content').innerHTML=`<div class="page"><div class="spread"><h1>连接与权限</h1>${btn('saveSettings','保存设置','check','primary')}</div>
    <p class="subtitle">设置仅对「${esc(p.name)}」生效。成员会把目标、验收条件、相关提问及获准的资料发送给所选服务。</p>
    <div class="panel"><h2>项目可用的服务</h2>
      <p>本地演示始终可用，不联网。CLI 需要预先安装并登录，也可能将内容发送到云端。</p>
      ${['codex','claude','api'].map(k=>`<label class="provider">${icon('cube',20)}<div><b>${providerNames[k]}</b>
        <small>${({codex:'使用本机 codex exec，在临时目录中以只读模式运行',claude:'使用本机 claude 非交互模式，禁用内置工具',api:'通过 Chat Completions 接口发送请求'})[k]}</small></div>
        <input type="checkbox" name="provider" value="${k}" ${p.allowed.includes(k)?'checked':''}></label>`).join('')}
      <label>API 基础地址<input id="base" value="${esc(p.apiBase)}" placeholder="https://api.openai.com/v1"></label>
      <label>API 密钥<input id="apiKey" type="password" autocomplete="off" placeholder="留空保留本项目当前地址的密钥"></label>
      <div class="spread"><small>密钥由 Windows 当前用户加密保存。更换地址或关闭 API 后清除旧密钥。</small>${btn('clearKey','清除密钥','','flat danger')}</div>
    </div>
    <div class="sectionHead"><h2>本地项目</h2>${btn('delete','移除项目','trash','outline danger',projects.length===1?'disabled':'')}</div>
    <small>请至少保留一个项目。删除会移除本地目标与对话记录。对已发出的请求，撤销权限不能撤回已传出的内容。</small>
  </div>`;
}
function jobButtons(j){
  const error=['failed','stopped'].includes(j.state);
  return `<div class="row">${pill([j.state,stateNames[j.state]])}
  ${(j.state==='running'||j.state==='queued')?btn('stop','停止','','flat danger',`data-id="${j.id}"`):''}
  ${error?btn('retry','重试','play','outline',`data-id="${j.id}"`):''}</div>`;
}
function showGoal(){
  const g=goal(),t=g.team,r=result(g);
  const jobs=g.jobs.filter(j=>j.step!=='chat');
  const count=jobs.filter(j=>j.state==='done').length;
  const canPause=g.jobs.some(j=>['queued','running'].includes(j.state))||g.paused;
  const state=status(g);
  const tabs=[['board','任务进度','home'],['chat','团队群聊','chat'],['result','交付成果','file']];
  const prev=$('#content');
  const opened=[...prev.querySelectorAll('details[open]')].map(d=>d.dataset.key);
  const focused=document.activeElement?.id, sel=$('#chatText')?.selectionStart;
  const html=`<div class="page detail">
    <div class="spread"><div class="row">${pill(state)}<span class="muted">${esc(t.name)}　·　${esc(t.lead)} 负责</span></div>
    ${canPause ? btn(g.paused?'resume':'pause',g.paused?'恢复调度':'暂停调度',g.paused?'play':'pause','outline','title="暂停后不再派发新任务，已开始的任务会继续"'):''}</div>
    <h1>${esc(g.title)}</h1>
    ${g.criteria?`<p class="criteria">验收标准　${esc(g.criteria)}</p>`:''}
    ${g.brief?`<details data-key="brief"><summary>查看资料片段</summary><pre>${esc(g.brief)}</pre></details>`:''}
    ${g.paused?'<p class="warning">已暂停派发。正在执行的任务会继续。中断的步骤需要重试并恢复调度。</p>':''}
    <div class="tabs">${tabs.map(([key,label,ic])=>btn('tab',label+(key==='result'&&state[0]==='review'?'<i class="dot review"></i>':''),ic,tab===key?'on':'',`data-tab="${key}"`)).join('')}</div>
    ${tab==='board'?`<div class="pacing"><b>${count} / ${jobs.length} 步已完成</b><progress value="${count}" max="${jobs.length}"></progress>
      ${r?.state==='done'?btn('tab','查看成果'+icon('arrow'),'','primary','data-tab="result"'):''}</div>
      ${jobs.map(j=>`<article class="job"><div class="spread"><div class="who">${face(t.members.findIndex(m=>m.name===j.owner),36)}
        <div><h3>${esc(j.title)}</h3><small>#${j.id}　${esc(j.owner)} · ${stepNames[j.step]}${j.depends.length?'　依赖 '+j.depends.map(n=>'#'+n).join('、'):''}</small></div></div>${jobButtons(j)}</div>
        ${j.error?`<p class="warning">${esc(j.error)}</p>`:''}
        ${j.output?`<details data-key="j${j.id}"><summary>查看输出</summary><pre>${cite(j.output)}</pre></details>`:
           `<p>${esc(j.input)}</p>`}</article>`).join('')}`:tab==='chat'?chatView(g):resultView(g,r)}
  </div>`;
  prev.innerHTML=html;
  for (const d of prev.querySelectorAll('details')) if(opened.includes(d.dataset.key))d.open=true;
  if(focused==='chatText' && $('#chatText')){
    $('#chatText').focus({preventScroll:true});
    $('#chatText').setSelectionRange(sel,sel);
  }
}
function chatView(g){
  const t=g.team;
  return `<div class="conversation">${g.jobs.filter(j=>j.step==='chat'||j.state==='done').map(j=>`
     ${j.step==='chat'?`<div class="mine">@${esc(j.owner)}　${esc(j.input)}</div>`:''}
     <div class="reply">${face(t.members.findIndex(m=>m.name===j.owner),34)}<div><div class="spread">
     <b>${esc(j.owner)}　<small>${stepNames[j.step]}</small></b>${j.state!=='done'?jobButtons(j):''}</div>
     <pre>${cite(j.output||j.error||stateNames[j.state])}</pre></div></div>`).join('')||'<p class="empty">可以先向团队成员提问。</p>'}</div>
     <div class="chatBox"><select id="to" aria-label="提问给">${t.members.map(m=>opt(m.name,'@'+m.name,chatTarget||t.lead)).join('')}</select>
     <input id="chatText" value="${esc(chatDraft)}" maxlength="3000" placeholder="提问或输入 @成员名 消息">
     ${btn('chat','发送','up','primary')}</div>`;
}
function resultView(g,r){
  if(!r)return '<div class="empty">负责人完成派工后，会在此汇总交付物。</div>';
  const history=g.jobs.filter(j=>['summary','revision'].includes(j.step)&&j!==r);
  return `<article class="panel"><div class="spread"><h2>${esc(r.title)}　v${history.length+1}</h2>${r.state==='done'?`<div class="row">${btn('word','Word','file','outline')}${btn('actions','Excel','file','outline')}${btn('copy','复制','copy','outline')}</div>`:jobButtons(r)}</div>
    <pre>${cite(r.output||r.error||'等待所有前置任务完成。')}</pre>
    ${r.state==='done'?`<div class="actions">${g.accepted?pill(['accepted','已验收']):btn('revise','退回修订','edit','outline')+btn('accept','验收通过','check','primary')}</div>`:''}
    </article>${history.map((h,i)=>`<details data-key="v${i}"><summary>查看 v${i+1}</summary><pre>${esc(h.output)}</pre></details>`).join('')}`;
}
function dialog(title, body, confirmAction='',confirmLabel='确定'){
  const el=$('#modal');
  el.className='';el.innerHTML=`<div class="spread"><h2>${title}</h2>${btn('cancel','','close','flat','aria-label="关闭"')}</div>${body}
    ${confirmAction?`<div class="actions">${btn('cancel','取消','','outline')}${btn(confirmAction,confirmLabel,'','primary')}</div>`:''}`;
  if(!el.open)el.showModal();
  el.querySelector('input,textarea')?.focus();
}
let clips=[];
function selectClips(rows){
  clips=rows;
  dialog('选择要提供的片段',`<p>当前仅在本机预览。选中的片段和文件名会加入目标，可在发送前修改。表格显示原值，PDF 请核对阅读顺序和漏页。</p>
    <input id="clipFilter" placeholder="在 ${rows.length} 段资料中搜索">
    <div class="clipList">${rows.map((x,i)=>`<label class="clip"><input type="checkbox" value="${i}"><div><b>${esc(x.place)}</b><pre>${esc(x.text)}</pre></div></label>`).join('')}</div>`,
    'include','加入目标');
  $('#modal').className='wide';
  $('#clipFilter').oninput=()=>{
    const q=$('#clipFilter').value.trim().toLowerCase();
    document.querySelectorAll('.clip').forEach(el=>el.hidden=!el.textContent.toLowerCase().includes(q));
  };
}
function includeClips(){
  const selection=[...document.querySelectorAll('.clip input:checked')];
  if(!selection.length)return;
  let index=Math.max(0,...[...composer.brief.matchAll(/^\[S(\d{1,5})\]/gm)].map(m=>+m[1]));
  const text=selection.map(el=>{
    const clip=clips[Number(el.value)];
    return '[S'+(++index)+'] '+clip.place+'\n'+clip.text;
  }).join('\n\n');
  const joined=[composer.brief,text].filter(Boolean).join('\n\n');
  if(joined.length>12000){$('#clipFilter').placeholder='所选内容过长，请减少至 12000 字以内';alert('片段合计超过 12000 字，请减少选择。');return}
  composer.brief=joined;
  $('#modal').close();openField='brief';renderExtra();
}
function sources(){
  const data=goal().brief.split(/(?=^\[S\d{1,5}\])/gm), entries={};
  for(const s of data){const m=s.match(/^\[S(\d{1,5})\]/);if(m)entries[m[1]]=s}
  return entries;
}
function cite(value){
  const data=sources();
  return esc(value).replace(/\[S(\d{1,5})\]/g,(token,id)=>data[id]?btn('source',token,'','ref',`data-id="${id}"`):token);
}
function rowHtml(row){
  return `<div class="actionRow">${['事项','负责人','截止日期','状态','依据'].map((label,i)=>`<input maxlength="2000" placeholder="${label}" value="${esc(row[i])}">`).join('')}${btn('removeRow','','close','flat','title="移除该行"')}</div>`
}
function editRows(rows){
  dialog('导出 Excel 行动清单',`<p>${rows.length?'请核对从交付成果中识别出的行动项，可直接修改。':'没有识别到标准行动表，请手动补充。'}</p>
    <div id="actionRows">${(rows.length?rows:[[]]).map(rowHtml).join('')}</div>${btn('addRow','添加事项','plus','flat')}`,
    'exportActions','另存为 Excel');
  $('#modal').className='wide';
}
$('#modal').addEventListener('close',()=>{clips=[];$('#modal').innerHTML=''});
document.addEventListener('input',e=>{
  const el=e.target, k=el.dataset.k;
  if(el.id==='goalText')composer.text=el.value;
  if(el.id==='extraText')composer[openField]=el.value;
  if(el.id==='chatText')chatDraft=el.value;
  if(el.id==='to')chatTarget=el.value;
  if(view==='settings' && !el.closest('dialog'))settingsEdited=true;
  if(view!=='team'||(!k&&el.id!=='lead'))return;
  dirty=true;
  const t=editor,m=t.members[memberIndex];
  if(el.id==='lead')t.lead=t.members[Number(el.value)].name;
  else if(k==='team')t.name=el.value;
  else{
    if(k==='name'){
      if(t.lead===m.name)t.lead=el.value;
      t.members.forEach(x=>{if(x.reviewer && x.reviewer===m.name)x.reviewer=el.value});
      $('.person.active b').textContent=el.value;
      $('#lead').options[memberIndex].textContent=el.value;
    }
    m[k]=el.type==='checkbox'?el.checked:el.value;
    if(k==='provider'){m.model='';teamView()}
  }
});
function start(){
  if(!composer.text.trim()){toast('先写下一个目标。',true);$('#goalText').focus();return}
  send('goal',composer);
}
function ask(){
  const g=goal();
  let text=chatDraft.trim(),target=$('#to').value;
  if(text.startsWith('@')){
    const m=text.match(/^@([^\s]+)\s+(.+)$/);
    if(!m || !g.team.members.some(a=>a.name===m[1]))return toast('请按 @成员名 空格 消息 的格式输入。',true);
    target=m[1];text=m[2].trim();
  }
  if(!text)return;
  send('chat',{text,target});chatDraft='';chatTarget=target;
}
document.addEventListener('keydown',e=>{
  if(e.isComposing||e.key!=='Enter'||$('#modal').open)return;
  if(e.target.id==='chatText'){e.preventDefault();ask()}
  if(e.ctrlKey&&view==='home'){e.preventDefault();start()}
});
document.addEventListener('click',e=>{
  const b=e.target.closest('[data-do]');
  if(!b||b.disabled)return;
  const {do:act,id,i,tab:key}=b.dataset;
  const p=project(),modal=$('#modal');
  switch(act){
    case 'home':case 'settings':case 'team':navigate(act,pid);break;
    case 'member':navigate('team',pid);memberIndex=Number(i);teamView();break;
    case 'pick':memberIndex=Number(i);teamView();break;
    case 'add':{
      if(editor.members.length>=12)return toast('最多 12 人。',true);
      let n=editor.members.length+1;
      while(editor.members.some(a=>a.name==='成员'+n))n++;
      editor.members.push({name:'成员'+n,role:'',prompt:'',provider:'demo',model:'',readBrief:false,reviewer:''});
      memberIndex=editor.members.length-1;dirty=true;teamView();$('input[data-k="name"]').select();break;
    }
    case 'remove':{
      const m=editor.members.splice(memberIndex,1)[0];
      editor.members.forEach(a=>{if(a.reviewer===m.name)a.reviewer=''});
      if(editor.lead===m.name)editor.lead=editor.members[0].name;
      memberIndex=0;dirty=true;teamView();break;
    }
    case 'saveTeam':send('team',{team:editor});break;
    case 'projects':
      dialog('切换项目',`<div class="projectList">${projects.map(x=>btn('switch',esc(x.name)+(x===p?icon('check'):''),'folder','nav',`data-id="${x.id}"`)).join('')}</div>${btn('newProject','新建项目','plus','outline')}`);break;
    case 'switch':modal.close();navigate('home',id);break;
    case 'newProject':
      if((dirty||settingsEdited)&&!confirm('新建项目会离开当前编辑，继续吗？'))break;
      dialog('新建项目',`<label>项目名称<input id="pName" maxlength="50" placeholder="输入名称"></label>
        <label>组建团队<select id="teamFrom">${opt('blank','从空白开始，仅含一位负责人','blank')}${opt('demo','使用本地演示团队')}
        ${projects.map(x=>opt(x.id,'复用 '+x.team.name+'（'+x.name+'）')).join('')}</select></label><p>项目之间隔离对话、资料和服务授权。复用团队会复制提示词，请确认其中没有敏感信息。</p>`,'create','创建项目');break;
    case 'create':{
      const from=$('#teamFrom').value;
      const team=from==='blank'?{name:'我的团队',lead:'负责人',members:[{name:'负责人',role:'组织分工与汇总',prompt:'',provider:'demo',model:'',readBrief:true,reviewer:''}]}:
         projects.find(x=>x.id===from)?.team;
      send('create',{text:$('#pName').value,team});break;
    }
    case 'cancel':modal.close();break;
    case 'newGoal':navigate('home',pid);$('#goalText')?.focus();break;
    case 'import':case 'actions':case 'word':send(act);break;
    case 'include':includeClips();break;
    case 'source':dialog('原文快照 · S'+id,'<pre>'+esc(sources()[id])+'</pre>');break;
    case 'addRow':$('#actionRows').insertAdjacentHTML('beforeend',rowHtml([]));break;
    case 'removeRow':b.parentElement.remove();break;
    case 'exportActions':{
      const rows=[...document.querySelectorAll('.actionRow')].map(r=>[...r.querySelectorAll('input')].map(v=>v.value.trim())).filter(r=>r[0]);
      if(!rows.length){alert('请至少填写一个事项。');break}
      send('excel',{rows});break;
    }
    case 'brief':case 'criteria':openField=act===openField?'':act;renderExtra();break;
    case 'example':
      composer.text=examples[i][2];composer.criteria=examples[i][3];
      $('#goalText').value=composer.text;openField='criteria';renderExtra();break;
    case 'start':start();break;
    case 'open':navigate('goal',pid,id);break;
    case 'tab':tab=key;showGoal();if(tab==='chat')$('#content').scrollTop=$('#content').scrollHeight;break;
    case 'stop':case 'retry':send(act,{jobId:Number(id)});break;
    case 'accept':case 'pause':case 'resume':case 'island':send(act);break;
    case 'chat':ask();break;
    case 'revise':
      dialog('退回负责人修订','<label>修改意见<textarea id="feedback" rows="4" maxlength="2000"></textarea></label>','revision','提交修订');break;
    case 'revision':
      if(!$('#feedback').value.trim())return;
      send('revise',{text:$('#feedback').value});modal.close();break;
    case 'copy':send('copy',{text:result(goal()).output});toast('已请求复制到剪贴板');break;
    case 'saveSettings':
      send('settings',{apiBase:$('#base').value,key:$('#apiKey').value,allowed:[...document.querySelectorAll('[name=provider]:checked')].map(c=>c.value)});break;
    case 'clearKey':if(confirm('清除当前项目的 API 密钥？'))send('clearKey');break;
    case 'delete':
      dialog('移除本地项目',`<p>本地记录将无法恢复。请输入完整项目名「${esc(p.name)}」确认。</p><input id="confirmName" autocomplete="off">`,'removeProject','移除');break;
    case 'removeProject':send('delete',{text:$('#confirmName').value});break;
    case 'quit':if(confirm('退出工作台并中断运行中的任务？'))send('quit');break;
  }
});
window.chrome.webview.addEventListener('message',event=>update(event.data));
send('init');
