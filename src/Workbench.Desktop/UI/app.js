'use strict';
const $ = s => document.querySelector(s);
const esc = v => String(v ?? '').replace(/[&<>"']/g, c => ({'&':'&amp;', '<':'&lt;', '>':'&gt;', '"':'&quot;', "'":'&#39;'}[c]));
const brand = `<!--LOGO-->`;
const paths = {
  calendar:'M5 5h14q2 0 2 2v12q0 2-2 2H5q-2 0-2-2V7q0-2 2-2M7 3v5M17 3v5M3 11h18M8 16l2 2 5-4',
  appearance:'M12 2a10 10 0 1 0 0 20 10 10 0 0 0 0-20Zm0 0v20M16 6v12m3-9v6',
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
const providerNames = {demo:'本地演示',codex:'Codex CLI',claude:'Claude Code',workBuddy:'WorkBuddy',deepSeekHarness:'DeepSeek Harness (dsh)',api:'OpenAI 兼容 API'};
const stateNames = {queued:'待执行',running:'执行中',done:'已完成',failed:'失败',stopped:'已停止'};
const stepNames = {plan:'分工',work:'执行',review:'复核',summary:'汇总',revision:'修订',chat:'对话'};
const examples = [
  ['flag','项目排期','为试点项目制定交付计划，标出关键依赖和延期风险。','按里程碑列明负责人、时间范围、依赖和验收依据。'],
  ['code','软件方案','为一个支持离线使用的任务管理应用设计首版技术方案。','给出功能边界、数据结构、开发顺序和测试清单。'],
  ['file','资料总结','整理我提供的会议纪要，提取已确定的决策、风险和行动项。','每项结论附依据，负责人或日期不明确时标为待确认。']
];
function face(i,size=44){
  const n=Math.max(0,i)%6;
  return `<span class="face orb${n}" aria-hidden="true" style="--size:${size}px"></span>`;
}
let programs={}, groupFilter='', memberSearch='';
let projects=[], pid, gid, view='home', tab='board', editor, memberIndex=0, dirty=false, toastTimer, settingsEdited=false;
let composer={text:'',criteria:'',brief:''}, chatDraft='', chatTarget='', openField='';
const project = () => projects.find(p=>p.id===pid);
const goal = () => project()?.goals.find(g=>g.id===gid);
const result = g => g.jobs.findLast(j=>['summary','revision'].includes(j.step));
const status = g => g.accepted ? ['accepted','已验收'] : g.paused ? ['queued','已暂停'] :
  g.jobs.some(j=>j.step!=='chat'&&['failed','stopped'].includes(j.state)) ? ['failed','需处理'] :
  roadmap.unanswered(g)?['review','待核对']:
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
  if(preview){preview=null;paint()}
  if(page==='appearance')preview={...appearance};
  if(id && id!==pid){roadmap.reset();pid=id;composer={text:'',criteria:'',brief:''};openField=''}
  if(g!==gid){chatDraft='';chatTarget=''}
  $('#toast').className='';gid=g; view=page;tab='board';dirty=false;settingsEdited=false;
  if(page==='team'){editor=structuredClone(project().team);memberIndex=0;groupFilter=memberSearch=''}
  render(true);
  $('#content').scrollTop=0;
}
function update(data) {
  if(data.saved){$('#modal').close();toast('已保存到本机');return}
  if(data.actions){editRows(data.actions);return}
  if(data.clips){if(data.project===pid && view==='home')selectClips(data.clips);return}
  if(data.openProject&&$('#modal').open)return;
  if(data.openProject){navigate(data.openGoal?'goal':'home',data.openProject,data.openGoal);return}
  if(data.appearance){
    appearance=data.appearance;
    if(!preview)paint();
  }
  if(data.programs)programs=data.programs;
  canInstall=data.canInstall;
  projects=data.projects;
  if(!project())pid=projects[0].id;
  if(data.preview){roadmap.preview(data.preview);return}
  if(data.changed){roadmap.changed(data.changed);toast(data.notice);return}
  if(data.error&&roadmap.error(data.error))return;
  if(data.connection){connectionResult(data.connection);return}
  if(data.probed){
    if($('#connectionMessage'))quickConnect(service);
    else{updatePrograms();toast(data.notice)}
    return;
  }
  if(data.error&&connecting){connectionResult({service,project:pid,message:data.error});return}
  if(data.error){if($('[data-do=start]'))$('[data-do=start]').disabled=false;toast(data.error,true);render(false);return}
  if(data.focusProject){
    if($('#modal').open)$('#modal').close();
    if(data.focusGoal){composer={text:'',criteria:'',brief:''};openField=''}
    navigate(data.focusGoal?'goal':'home',data.focusProject,data.focusGoal,true);
  }else if(data.notice && view==='appearance'){
    settingsEdited=false;preview={...appearance};paint();showAppearance();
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
    <div class="navs">${nav('home','工作台','home')}${nav('schedule','项目推进','calendar')}${nav('team','团队管理','people')}${nav('settings','连接与权限','gear')}${nav('appearance','主题与外观','appearance')}</div>
    <div class="minor">近期目标 ${btn('newGoal','','plus','flat','title="新建目标"')}</div>
    <div id="recent">${p.goals.map(g=>btn('open',`<i class="dot ${status(g)[0]}"></i><span>${esc(g.title)}</span>`,'','nav recent '+(g.id===gid?'active':''),`data-id="${g.id}" title="${esc(g.title)}"`)).join('')||'<small>暂无进行中的目标</small>'}</div>
    <div class="foot">${icon('screen',19)}<div>本地工作区<small>数据保存在本机</small></div>${btn('quit','','exit','flat','title="退出工作台"')}</div>`;
  const title=({home:'工作台',team:'团队管理',schedule:'项目推进',settings:'连接与权限',appearance:'主题与外观',goal:'目标详情'})[view];
  const team=goal()?.team??p.team;
  $('#header').innerHTML=`<div class="crumb">${icon('folder',16)}<span>${esc(p.name)}</span>${icon('next',14)}<b>${title}</b></div>
    <div class="row"><span id="teamState">${team.members.every(m=>m.provider==='demo')?pill(['demo','离线演示']):pill(['done','已配置模型'])}</span>
    ${btn('island','悬浮窗','pin','outline')}</div>`;
  const box=$('#content'), old=box.scrollTop;
  if(view==='goal'&&goal())showGoal();
  else if(view==='home'){
    if(force||!$('#goalText')){home();refreshDispatch()}
    else $('#teamState').innerHTML=assignment().pending.length?pill(['review','待连接']):assignment().calls.every(m=>m.provider==='demo')?pill(['demo','离线演示']):pill(['done','服务已授权']);
    $('#records').innerHTML=recentRows();
  }else if(view==='schedule')roadmap.show();
  else if(force&&view==='team')teamView();
  else if(force&&view==='settings')settings();
  else if(force&&view==='appearance')showAppearance();
  if(!force)box.scrollTop=old;
}
function recentRows(){
  return project().goals.slice(0,5).map(g=>{
    let jobs=g.jobs.filter(j=>j.step!=='chat');
    return `<button class="record" data-do="open" data-id="${g.id}">${icon('flag')}<strong>${esc(g.title)}</strong><span>${jobs.filter(j=>j.state==='done').length} / ${jobs.length} 步</span>${pill(status(g))}${icon('next')}</button>`;
  }).join('') || `<div class="emptyLine">${icon('clock',20)}开始协作后，可在这里继续查看进度和成果。</div>`;
}
function groups(t){return [...new Set(t.members.map(m=>m.group).filter(Boolean))]}
function home(){
  const t=project().team, choices=groups(t);
  if(composer.group && !choices.includes(composer.group))delete composer.group;
  $('#content').innerHTML=`<div class="page welcome">
    <h1>今天想让团队完成什么？</h1>
    <div class="glow"><div class="composer">
      <textarea maxlength="1000" id="goalText" placeholder="描述你的目标，或从下方选择一个示例…" aria-label="目标描述">${esc(composer.text)}</textarea>
      <div id="extra" hidden><label></label><textarea id="extraText"></textarea></div>
      <div class="spread"><div class="row">
        ${btn('import','导入资料','paperclip','soft')}${btn('brief','片段','file','soft')}${btn('criteria','验收标准','flag','soft')}
      </div><div class="row routing"><div class="route">${icon('people',16)}<select id="dispatch" aria-label="派工方式">
        ${opt('auto','负责人自动派工',composer.group==null?'auto':null)}
        ${opt('all','全队执行 · '+t.members.length+' 人',composer.group===''?'all':null)}
        ${choices.map((group,i)=>opt(i,group+' · '+t.members.filter(m=>m.group===group).length+' 人',group===composer.group?i:-1)).join('')}
        </select></div>${btn('start','开始协作'+icon('arrow'),'','primary')}</div></div>
    </div></div>
    <div id="dispatchInfo" aria-live="polite"></div>
    <div class="examples"><span>快速开始</span>${examples.map(([ic,title],i)=>btn('example',title,ic,'tiny',`data-i="${i}"`)).join('')}</div>
    <div class="sectionHead"><h2><span id="memberTitle"></span> <span class="count" id="memberCount"></span></h2>${btn('team',t.members.length>6?'管理全部 '+t.members.length+' 人':'编辑团队','edit','flat')}</div>
    <div class="members"></div>
    <div class="sectionHead"><h2>最近目标</h2>${btn('newGoal','新建目标','plus','flat')}</div><div id="records"></div>
  </div>`;
  $('#dispatch').onchange=e=>{
    const v=e.target.value;
    composer.group=v==='auto'?null:v==='all'?'':choices[Number(v)];
    refreshDispatch();
  };
  renderExtra();
}

function assignment(){
  const t=project().team,auto=composer.group==null;
  const members=t.members,lead=members.find(m=>m.name===t.lead);
  const workers=members.filter(m=>!composer.group||m.group===composer.group);
  const reviews=workers.filter(m=>m.reviewer).map(m=>members.find(x=>x.name===m.reviewer));
  const calls=[...workers,...reviews,lead];
  const actors=new Set(calls);
  const pending=[...actors].filter(m=>m.provider!=='demo'&&(!project().allowed.includes(m.provider)||
    (m.provider!=='api'&&!programs[m.provider])));
  return {workers,reviews,lead,calls,actors,pending,auto};
}
function refreshDispatch(){
  const t=project().team, {workers,reviews,lead,calls,actors,pending,auto}=assignment();
  const selected=auto?t.members:[...actors];
  const modelSteps=calls.filter(m=>m.provider!=='demo').length;
  const details=auto?'负责人将按目标分工，调用次数取决于计划。':
    `${workers.length} 人执行 · ${reviews.length} 次复核 · ${esc(lead.name)} 汇总　${modelSteps?'预计调用外部 Agent '+modelSteps+' 次':'仅本地演示'}`;
  const next=pending[0], direct=next&&quick(next.provider);
  const allDemo=selected.every(m=>m.provider==='demo');
  $('#teamState').innerHTML=allDemo?pill(['demo','离线演示']):pending.length?pill(['review','待连接']):pill(['done','服务已授权']);
  $('#dispatchInfo').innerHTML=auto&&!pending.length&&selected.length<=6?'':`<div class="spread">
    <span>${details}</span>${btn('participants','查看分工','people','flat')}</div>`;
  if(next){
    const missing=!project().allowed.includes(next.provider)?'未授权':'未检测到';
    $('#dispatchInfo').innerHTML+=`<div class="spread pending"><span>${esc(next.name)} 使用的 ${providerNames[next.provider]} ${missing}${pending.length>1?'，共 '+pending.length+' 名成员待配置':''}</span>
      ${direct?connectButton(next.provider):btn('settings','去设置','gear','flat')}</div>`;
  }
  $('#memberTitle').textContent=composer.group?composer.group+' · 参与成员':t.name;
  $('#memberCount').textContent=selected.length;
  $('.members').innerHTML=selected.slice(0,6).map(m=>{
    const i=t.members.indexOf(m);
    return `<button class="card" data-do="member" data-i="${i}">
      <div class="who">${face(i,46)}<div><b>${esc(m.name)} ${m.name===t.lead?'<em>负责人</em>':''}</b>
      <small>${esc([m.group,m.role].filter(Boolean).join(' · ')||'按目标分工')}</small></div></div>
      <div class="meta">${icon('cube',15)}<span>${esc([providerNames[m.provider],m.model].filter(Boolean).join(' · '))}</span>${icon('next',15)}</div></button>`;
  }).join('');
}
function showParticipants(){
  const {workers,reviews,lead,actors,auto}=assignment();
  dialog(auto?'自动派工范围':'本次分工',`<p>${auto?'负责人将根据目标选择执行成员。':'按当前职责分头执行，结果交给负责人汇总。'}本项目最多同时执行 ${project().team.parallelism} 项。</p>
    <div class="peopleList">${[...actors].map(m=>{
      const roles=[!auto&&workers.includes(m)?'执行':'',reviews.includes(m)?'复核':'',m===lead?'汇总':''].filter(Boolean);
      return `<div class="row">${face(project().team.members.indexOf(m),30)}
       <div><b>${esc(m.name)}</b><small>${providerNames[m.provider]} · ${m.readBrief?'可读片段':'不读片段'}</small></div>
       <span>${auto?(m===lead?'负责人':'候选成员'):roles.join(' · ')}</span></div>`;
    }).join('')}</div>`);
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

const capacity=64;
function renderRoster(){
  const t=editor, q=memberSearch.toLowerCase().trim();
  $('#rosterList').innerHTML=t.members.map((m,i)=>{
    if(groupFilter&&groupFilter!==m.group)return '';
    if(q&&![m.name,m.role,m.group,providerNames[m.provider]].some(v=>v?.toLowerCase().includes(q)))return '';
    return `<button class="person ${i===memberIndex?'active':''}" data-do="pick" data-i="${i}" title="${esc(m.name+' · '+m.role)}">
      ${face(i,32)}<span><b>${esc(m.name)}</b><small>${esc(m.group||providerNames[m.provider])}</small></span></button>`;
  }).join('')||'<small>没有匹配的成员</small>';
}
function teamView(){
  const t=editor,m=t.members[memberIndex], choices=groups(t);
  const input=(field,label,val,max)=>`<label>${label}<input ${field==="role"?'placeholder="留空，由团队根据目标分工"':""} data-k="${field}" maxlength="${max}" value="${esc(val)}"></label>`;
  const full=t.members.length>=capacity?'disabled':'';
  if(!choices.includes(groupFilter))groupFilter='';
  $('#content').innerHTML=`<div class="page editTeam">
    <div class="spread"><h1>团队管理</h1>${btn('saveTeam','保存团队','check','primary')}</div>
    <p class="subtitle">配置用于新目标。并发上限对本项目后续调度生效，已运行的任务将继续。</p>
    <div class="grid basics">
      ${input('team','团队名称',t.name,40)}
      <label>负责人<select id="lead">${t.members.map((u,i)=>opt(i,u.name,t.members.findIndex(a=>a.name===t.lead))).join('')}</select></label>
      <label>同时执行<select data-k="parallelism">${Array.from({length:8},(_,i)=>opt(i+1,(i+1)+' 个任务',t.parallelism)).join('')}</select></label>
    </div>
    <div class="editor">
      <div class="roster"><div class="spread"><h3>成员 <span class="count">${t.members.length} / 64</span></h3>${btn('add','','plus','outline','title="添加成员" '+full)}</div>
      ${choices.length?`<select id="filterGroup" aria-label="按小组筛选">${opt('','全部小组',groupFilter)}${choices.map(g=>opt(g,g,groupFilter)).join('')}</select>`:''}
      ${t.members.length>5?`<input type="search" id="findMember" placeholder="搜索成员或 Agent" value="${esc(memberSearch)}">`:''}
      <div id="rosterList"></div>
      ${btn('add','添加成员','plus','soft add',full)}
      ${btn('move','调整小组','people','flat add')}</div>
      <div class="profile">
        <div class="spread"><div class="who">${face(memberIndex,38)}<b>成员设置</b></div><div class="row">
          ${btn('batch','批量创建','copy','outline',full)}${btn('remove','','trash','flat danger','title="移除成员" '+(t.members.length===1?'disabled':''))}</div></div>
        <div class="grid two">
          ${input('name','成员名称',m.name,20)}
          <label>所属小组<input list="existingGroups" data-k="group" maxlength="24" placeholder="选择或输入新小组" value="${esc(m.group)}"></label>
          <datalist id="existingGroups">${choices.map(g=>opt(g,g)).join('')}</datalist>
        </div>
        ${input('role','职责（选填）',m.role,100)}
        <label>提示词<textarea data-k="prompt" rows="2" maxlength="3000" placeholder="描述该成员的工作方法和交付要求">${esc(m.prompt)}</textarea></label>
        <div class="grid two"><label>模型调用<select data-k="provider">${Object.entries(providerNames).map(([k,v])=>opt(k,v,m.provider)).join('')}</select></label>
          <label>模型名称<input data-k="model" maxlength="150" placeholder="${m.provider==='deepSeekHarness'?'由 dsh 配置选择':m.provider==='demo'?'本地固定模板':'API 必填，CLI 可留空'}" value="${esc(m.model)}" ${['demo','deepSeekHarness'].includes(m.provider)?'disabled':''}></label>
        </div>
        ${quick(m.provider)?quickStatus(m.provider):''}
        <div class="grid two"><label>成果交给谁复核<select data-k="reviewer">${opt('','无需复核',m.reviewer)}
        ${t.members.filter(a=>a!==m).map(u=>opt(u.name,u.name,m.reviewer)).join('')}</select></label>
        <label class="check"><input type="checkbox" data-k="readBrief" ${m.readBrief?'checked':''}>允许读取资料片段</label></div>
        <small>${m.provider==='workBuddy'?'使用非官方 workbuddy-cli，可能在本机保留对话。请确认信任此工具。':
        '同一 Agent 可用于多名成员。每位成员单独接收任务和 @ 提问，复核与汇总会传递相关成果。'}</small>
      </div>
    </div>
  </div>`;
  updatePrograms();renderRoster();
  $('.person.active')?.scrollIntoView({block:'nearest'});
  if($('#filterGroup'))$('#filterGroup').onchange=e=>{groupFilter=e.target.value;renderRoster()};
  if($('#findMember'))$('#findMember').oninput=e=>{memberSearch=e.target.value;renderRoster()};
}

function moveDialog(){
  const list=editor.members;
  dialog('调整小组',`<p>勾选成员后可以移到已有小组或新建小组。提示词、资料权限和复核人都会保留。</p>
    <div class="row"><input id="filterMove" type="search" placeholder="搜索成员、小组或 Agent">
    ${btn('checkMatches','全选当前结果','','outline')}</div>
    <div class="peopleList moveList">${list.map((m,i)=>`<label class="row">
      <input type="checkbox" name="move" value="${i}" ${groupFilter&&groupFilter===m.group?'checked':''}>
      ${face(i,27)}<div><b>${esc(m.name)}</b><small>${providerNames[m.provider]}</small></div>
      <span>${esc(m.group||'未分组')}</span></label>`).join('')}</div>
    <div class="spread"><span id="chosen"></span>${btn('clearChecks','清空选择','','flat')}</div>
    <label>目标小组<input id="moveGroup" list="moveOptions" maxlength="24" placeholder="输入或选择小组，留空则移出原组"></label>
    <datalist id="moveOptions">${groups(editor).map(g=>opt(g,g)).join('')}</datalist>`,'applyMove','应用分组');
  $('#filterMove').oninput=e=>{
    const q=e.target.value.toLowerCase().trim();
    document.querySelectorAll('.moveList label').forEach(el=>el.hidden=!el.textContent.toLowerCase().includes(q));
  };
  $('#modal').oninput=updateChoice;
  updateChoice();
}
function updateChoice(){
  const count=document.querySelectorAll('[name=move]:checked').length;
  $('#chosen').textContent='已选择 '+count+' 人';
  $('[data-do=applyMove]').disabled=!count;
}

function batchDialog(){
  const m=editor.members[memberIndex], limit=capacity-editor.members.length;
  if(!limit)return;
  dialog('批量创建成员',`<p>使用「${esc(m.name)}」的 ${esc(providerNames[m.provider])}、模型和提示词。新成员各自接收任务，不复制对话、复核关系或资料权限。</p>
    <div class="grid batchGrid">
      <label>小组名称<input id="groupName" maxlength="24" value="${esc(m.group||'协作组')}"></label>
      <label>名称前缀<input id="prefix" maxlength="18" value="${esc(m.name.slice(0,18))}"></label>
      <label>人数<input id="copies" type="number" min="1" max="${limit}" value="${Math.min(limit,3)}"></label>
    </div>
    <label>分别指定职责（可选，每行一人）<textarea id="roles" rows="3" placeholder="留空时沿用原职责，也可由团队按目标分工"></textarea></label>
    <div id="previewList"></div><p id="previewNote" role="status"></p>`,'confirmBatch','添加到团队');
  $('#modal').className='batch';
  $('#modal').oninput=previewBatch;
  previewBatch();
}
function buildBatch(){
  const m=editor.members[memberIndex], group=$('#groupName').value.trim(), prefix=$('#prefix').value.trim();
  const count=Number($('#copies').value), max=capacity-editor.members.length;
  if(!Number.isInteger(count)||count<1||count>max)return '可新增 1–'+max+' 名成员。';
  if(!group||!prefix||/[\s@]/.test(prefix))return '请填写小组名和前缀，前缀不能含空格或 @。';
  const roles=$('#roles').value.trimEnd().split('\n').map(x=>x.trim());
  if(roles.length>count||roles.some(v=>v.length>100))return '职责行数不能超过人数，每行最多 100 字。';
  const names=new Set(editor.members.map(u=>u.name.toLowerCase()));
  let n=1;
  const list=Array.from({length:count},(_,i)=>{
    let name;
    do {name=prefix+String(n++).padStart(2,'0')}while(names.has(name.toLowerCase()));
    return {...m,name,group,role:roles[i]||m.role,readBrief:false,reviewer:''};
  });
  return list;
}
function previewBatch(){
  const list=buildBatch(), valid=Array.isArray(list);
  $('[data-do="confirmBatch"]').disabled=!valid;
  $('#previewList').innerHTML=valid?list.map((m,i)=>`<div class="row">${face(editor.members.length+i,24)}<b>${esc(m.name)}</b><span>${esc(m.role||'按目标分工')}</span></div>`).join(''):'';
  $('#previewNote').className=valid?'':'warning';
  $('#previewNote').textContent=valid?'新增 '+list.length+' 人，合计 '+(list.length+editor.members.length)+' 人。保存团队后生效，创建时不会调用模型。':list;
}


const quick=k=>k==='deepSeekHarness'||k==='workBuddy';
let canInstall=false, connecting=false, service='';
function testModel(k){
  if(view==='team')return editor.members[memberIndex].model;
  if(view==='home')return assignment().pending.find(m=>m.provider===k)?.model||'';
  return '';
}
function connectButton(k){
  return btn('quick',project().allowed.includes(k)?'测试连接':'连接','', 'outline',`data-service="${k}"`);
}
function quickStatus(k){
  return `<div class="quickStatus spread"><div class="row"><span data-cli="${k}"></span>
    <small>${k==='workBuddy'?'第三方 workbuddy-cli':'dsh headless · 只读'}</small></div>${connectButton(k)}</div>`;
}
function quickConnect(k){
  service=k;
  const p=project(),buddy=k==='workBuddy',installed=programs[k];
  const pkg=buddy?'workbuddy-cli@1.5.0':'@deepseek-ai/dsh@0.3.0-rc.5';
  const model=testModel(k);
  dialog('连接 '+providerNames[k],`<p>${buddy?'通过第三方 workbuddy-cli 连接。它会使用自己的会话和本地记录，请确认信任此工具。':'通过官方 dsh headless 连接。使用只读模式，自动拒绝需人工批准的工具请求。'}</p>
    <div class="spread"><span data-cli="${k}"></span>${btn('probe','重新检测','search','flat')}</div>
    ${installed?`${buddy?`<p>已有登录状态可直接测试。首次使用可以在浏览器中完成登录。</p>
      ${btn('login','登录 WorkBuddy','exit','outline')}${model?`<p>测试模型　${esc(model)}</p>`:''}`:
      `<label>DeepSeek API 密钥（选填）<input type="password" id="dshKey" autocomplete="off" maxlength="2048" placeholder="${p.hasDshKey?'留空使用已保存的密钥':'已配置 dsh 时可留空'}"></label>
       <p>成功后由 Windows 为当前项目加密保存。关闭本项目的 dsh 权限会清除保存的密钥。</p>`}
      <p>向服务发送一次测试请求，不附带项目资料，可能计费。连接成功后将为「${esc(p.name)}」授权该服务。</p>`:
      `<p>${canInstall?'将在工作台的本地目录通过 npm 安装 '+pkg+'。不会更改全局安装。':'请先安装带 npm 的 Node.js（'+(buddy?'18 或更新版本':'24.22.3 及以上的 24.x 或 26.13.1 以上版本')+'），然后重新检测。'}</p>`}
    <p role="status" id="connectionMessage"></p>`,
    installed?'connect':canInstall?'install':'openNode',installed?'测试并连接':canInstall?'安装连接工具':'打开 Node.js 官网');
  updatePrograms();
}
function runConnection(action){
  connecting=true;
  $('#modal').querySelectorAll('button,input').forEach(el=>el.disabled=true);
  $('#connectionMessage').className='';
  $('#connectionMessage').innerHTML=({connect:'正在测试连接…',install:'正在安装…',login:'请在浏览器完成登录…'})[action]+btn('cancelConnect','取消操作','','flat');
  send(action,{service,key:$('#dshKey')?.value||'',model:testModel(service)});
  if($('#dshKey'))$('#dshKey').value='';
}
function connectionResult(res){
  connecting=false;
  if(pid!==res.project||service!==res.service||!$('#connectionMessage'))return;
  if(res.success&&res.action==='connect'){
    $('#modal').close();
    if(view==='team')teamView();
    if(view==='settings')$('[name=provider][value="'+service+'"]').checked=true;
    if(view==='home')refreshDispatch();
    updatePrograms();
    toast(res.message);
  }else{
    quickConnect(service);
    $('#connectionMessage').className=res.success?'':'warning';
    $('#connectionMessage').textContent=res.message;
  }
}
$('#modal').addEventListener('cancel',e=>{if(connecting)e.preventDefault()});

function updatePrograms(){
  for(const el of document.querySelectorAll('[data-cli]')){
    const ok=programs[el.dataset.cli];
    el.className=ok?'pill done':'pill';
    el.textContent=ok?'已检测到':'未检测到';
  }
}
function settings(){
  const p=project();
  $('#content').innerHTML=`<div class="page"><div class="spread"><h1>连接与权限</h1>${btn('saveSettings','保存设置','check','primary')}</div>
    <p class="subtitle">设置仅对「${esc(p.name)}」生效。成员会把目标、验收条件、相关提问及获准的资料发送给所选服务。</p>
    <div class="panel"><div class="spread"><h2>项目可用的服务</h2>${btn('probe','重新检测','search','outline')}</div>
      <p>检测仅检查本机安装位置，不验证登录。CLI 可能联网、保留记录或使用本机配置的工具，请只授权信任的服务。</p>
      ${['codex','claude','deepSeekHarness','workBuddy','api'].map(k=>`<label class="provider">${icon('cube',20)}<div><b>${providerNames[k]}</b>
        <small>${({codex:'使用 codex exec，以临时只读会话运行',claude:'使用 claude 非交互模式，禁用内置工具',
          deepSeekHarness:'通过 dsh headless 以只读模式执行，可直接配置密钥',
          workBuddy:'使用第三方 workbuddy-cli，可在这里安装并登录',
          api:'通过 Chat Completions 接口发送请求'})[k]}</small></div>
        ${k==='api'?'':`<span data-cli="${k}"></span>`}
        ${quick(k)?connectButton(k):''}
        <input aria-label="${providerNames[k]}" type="checkbox" name="provider" value="${k}" ${p.allowed.includes(k)?'checked':''}></label>`).join('')}
      <label>API 基础地址<input id="base" value="${esc(p.apiBase)}" placeholder="https://api.openai.com/v1"></label>
      <label>API 密钥<input id="apiKey" type="password" autocomplete="off" placeholder="留空保留本项目当前地址的密钥"></label>
      <div class="spread"><small>密钥由 Windows 当前用户加密保存。更换地址或关闭 API 后清除旧密钥。</small>${btn('clearKey','清除密钥','','flat danger')}</div>
    </div>
    <div class="sectionHead"><h2>本地项目</h2>${btn('delete','移除项目','trash','outline danger',projects.length===1?'disabled':'')}</div>
    <small>请至少保留一个项目。删除会移除本地目标与对话记录。对已发出的请求，撤销权限不能撤回已传出的内容。</small>
  </div>`;
  updatePrograms();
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
  const replaced=new Set(jobs.filter(x=>x.replaces).map(x=>x.replaces));
  const count=jobs.filter(j=>j.state==='done').length;
  const canPause=g.jobs.some(j=>['queued','running'].includes(j.state))||g.paused;
  const state=status(g);
  const tabs=[['board','任务进度','home'],['chat','团队群聊','chat'],['result','交付成果','file']];
  const prev=$('#content');
  const opened=[...prev.querySelectorAll('details[open]')].map(d=>d.dataset.key);
  const focused=document.activeElement?.id, sel=$('#chatText')?.selectionStart;
  const html=`<div class="page detail">
    <div class="spread"><div class="row">${pill(state)}<span class="muted">${esc(t.name)}　·　${esc(t.lead)} 负责${g.group==null?'':'　·　'+esc(g.group||'全队')+'执行'}</span></div>
    ${canPause ? btn(g.paused?'resume':'pause',g.paused?'恢复调度':'暂停调度',g.paused?'play':'pause','outline','title="暂停后不再派发新任务，已开始的任务会继续"'):''}</div>
    <h1>${esc(g.title)}</h1>
    ${g.criteria?`<p class="criteria">验收标准　${esc(g.criteria)}</p>`:''}
    ${g.brief?`<details data-key="brief"><summary>查看资料片段</summary><pre>${esc(g.brief)}</pre></details>`:''}
    ${roadmap.questionCards(g)}
    ${g.paused?'<p class="warning">已暂停派发。正在执行的任务会继续。中断的步骤需要重试并恢复调度。</p>':''}
    <div class="tabs">${tabs.map(([key,label,ic])=>btn('tab',label+(key==='result'&&state[0]==='review'?'<i class="dot review"></i>':''),ic,tab===key?'on':'',`data-tab="${key}"`)).join('')}</div>
    ${tab==='board'?`<div class="pacing"><b>${count} / ${jobs.length} 步已完成</b><progress value="${count}" max="${jobs.length}"></progress>
      ${r?.state==='done'?btn('tab','查看成果'+icon('arrow'),'','primary','data-tab="result"'):''}</div>
      ${jobs.map(j=>`<article class="job"><div class="spread"><div class="who">${face(t.members.findIndex(m=>m.name===j.owner),36)}
        <div><h3>${esc(j.title)}</h3><small>#${j.id}　${esc(j.owner)} · ${stepNames[j.step]}${j.depends.length?'　依赖 '+j.depends.map(n=>'#'+n).join('、'):''}${j.replaces?'　更新自 #'+j.replaces:''}${replaced.has(j.id)?'　· 旧版':''}</small></div></div>${jobButtons(j)}</div>
        ${j.feedback?`<p class="msAlert">退回意见　${esc(j.feedback)}</p>`:''}
        ${j.step==='work'&&!g.accepted&&r?.state==='done'&&!replaced.has(j.id)?btn('rework','退回单项','edit','flat rework',`data-id="${j.id}"`):''}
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
    ${r.state==='done'?`<div class="actions resultActions">${btn('previewPlan','加入项目计划','calendar','outline')}${g.accepted?pill(['accepted','已验收']):btn('revise','退回修订','edit','outline')+btn('accept','验收通过','check','primary',roadmap.unanswered(g)?'disabled title="请先核对日期"':'')}</div>`:''}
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
  dialog('选择要提供的片段',`<p>仅在本机预览。勾选后，文件名、位置、修改时间和选段会加入目标，可在发送前编辑。请核对表格和 PDF 阅读顺序。</p>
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
    return '[S'+(++index)+'] '+clip.place.replaceAll('\n',' ')+'\n'+clip.text.replace(/^\[S(\d{1,5})\]/gm,'［S$1］');
  }).join('\n\n');
  const joined=[composer.brief,text].filter(Boolean).join('\n\n');
  if(joined.length>12000){$('#clipFilter').placeholder='所选内容过长，请减少至 12000 字以内';alert('片段合计超过 12000 字，请减少选择。');return}
  composer.brief=joined;
  $('#modal').close();openField='brief';renderExtra();
}
function sources(g=goal()){
  const data=g.brief.split(/(?=^\[S\d{1,5}\])/gm), entries={};
  for(const s of data){const m=s.match(/^\[S(\d{1,5})\]/);if(m&&entries[m[1]]===undefined)entries[m[1]]=s}
  return entries;
}
function cite(value){
  const data=sources();
  return esc(value).replace(/\[S(\d{1,5})\]/g,(token,id)=>data[id]?btn('source',token,'','ref',`data-id="${id}"`):token);
}
function rowHtml(row){
  return `<div class="actionRow">${['事项','负责人','截止日期','状态','依赖','依据'].map((label,i)=>`<input maxlength="2000" placeholder="${label}" value="${esc(row[i])}">`).join('')}${btn('removeRow','','close','flat','title="移除该行"')}</div>`
}
function editRows(rows){
  dialog('导出 Excel 行动清单',`<p>${rows.length?'请核对行动项和依赖编号。导出包含本目标的日期决定和编号资料快照。':'请手动补充行动项。导出包含本目标的日期决定和编号资料快照。'}</p>
    <div id="actionRows">${(rows.length?rows:[[]]).map(rowHtml).join('')}</div>${btn('addRow','添加事项','plus','flat')}`,
    'exportActions','另存为 Excel');
  $('#modal').className='wide';
}
$('#modal').addEventListener('close',()=>{clips=[];$('#modal').oninput=null;$('#modal').innerHTML=''});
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
  else if(k==='parallelism')t.parallelism=Number(el.value);
  else{
    if(k==='name'){
      if(t.lead===m.name)t.lead=el.value;
      t.members.forEach(x=>{if(x.reviewer && x.reviewer===m.name)x.reviewer=el.value});
      if($('.person.active b'))$('.person.active b').textContent=el.value;
      $('#lead').options[memberIndex].textContent=el.value;
    }
    m[k]=el.type==='checkbox'?el.checked:el.value;
    if(k==='provider'){m.model='';teamView()}
    if(k==='group')renderRoster()
  }
});
function start(){
  if(!composer.text.trim()){toast('先写下一个目标。',true);$('#goalText').focus();return}
  const {pending}=assignment();
  if(pending.length){$('#dispatchInfo').scrollIntoView({block:'nearest'});return toast('请先连接或授权相关成员的服务。',true)}
  if($('[data-do=start]').disabled)return;
  $('[data-do=start]').disabled=true;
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
    case 'mode':choose('mode',b.dataset.mode);break;
    case 'color':choose(b.dataset.key,b.dataset.color);break;
    case 'resetLook':preview={...defaults};settingsEdited=true;showAppearance();paint();break;
    case 'saveLook':send('appearance',{appearance:preview});break;
    case 'probe':send('probe');break;
    case 'quick':e.preventDefault();quickConnect(b.dataset.service);break;
    case 'openNode':send('openNode');break;
    case 'connect':case 'install':case 'login':runConnection(act);break;
    case 'cancelConnect':send(act);b.disabled=true;break;
    case 'home':case 'settings':case 'appearance':case 'team':navigate(act,pid);break;
    case 'member':navigate('team',pid);memberIndex=Number(i);teamView();break;
    case 'pick':memberIndex=Number(i);teamView();break;
    case 'move':moveDialog();break;
    case 'checkMatches':
      document.querySelectorAll('.moveList label:not([hidden]) input').forEach(el=>el.checked=true);updateChoice();break;
    case 'clearChecks':
      document.querySelectorAll('[name=move]').forEach(el=>el.checked=false);updateChoice();break;
    case 'applyMove':{
      const moved=[...document.querySelectorAll('[name=move]:checked')];
      if(!moved.length)return;
      const target=$('#moveGroup').value.trim();
      moved.forEach(el=>editor.members[Number(el.value)].group=target);
      memberIndex=Number(moved[0].value);groupFilter=target;memberSearch='';dirty=true;
      modal.close();teamView();toast('已调整 '+moved.length+' 名成员的小组，请保存团队。');break;
    }
    case 'batch':batchDialog();break;
    case 'confirmBatch':{
      const members=buildBatch();
      if(!Array.isArray(members))return;
      memberIndex=editor.members.length;
      editor.members.push(...members);
      memberSearch=groupFilter='';dirty=true;modal.close();teamView();
      toast('已添加 '+members.length+' 名成员，请保存团队。');break;
    }
    case 'add':{
      if(editor.members.length>=capacity)return toast('最多 64 人。',true);
      memberSearch=groupFilter='';
      let n=editor.members.length+1;
      while(editor.members.some(a=>a.name==='成员'+n))n++;
      editor.members.push({name:'成员'+n,role:'',prompt:'',provider:'demo',model:'',group:'',readBrief:false,reviewer:''});
      memberIndex=editor.members.length-1;dirty=true;teamView();$('input[data-k="name"]').select();break;
    }
    case 'remove':{
      const m=editor.members.splice(memberIndex,1)[0];
      editor.members.forEach(a=>{if(a.reviewer===m.name)a.reviewer=''});
      if(editor.lead===m.name)editor.lead=editor.members[0].name;
      memberIndex=0;dirty=true;teamView();break;
    }
    case 'saveTeam':
      editor.members.forEach(m=>m.group=(m.group||'').trim());
      send('team',{team:editor});break;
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
    case 'participants':showParticipants();break;
    case 'start':start();break;
    case 'open':navigate('goal',pid,id);break;
    case 'tab':tab=key;showGoal();if(tab==='chat')$('#content').scrollTop=$('#content').scrollHeight;break;
    case 'stop':case 'retry':send(act,{jobId:Number(id)});break;
    case 'accept':case 'pause':case 'resume':case 'island':send(act);break;
    case 'chat':ask();break;
    case 'revise':
      dialog('退回负责人修订',`<label>修改意见<textarea id="feedback" rows="4" maxlength="2000"></textarea></label>
        ${goal().questions.some(q=>q.decisions.length)?btn('insertDecisions','将已核对的决定填入意见','plus','flat'):''}`,'revision','提交修订');break;
    case 'insertDecisions':
      $('#feedback').value=[$('#feedback').value,...goal().questions.filter(q=>q.decisions.length).map(q=>q.topic+' · '+q.decisions.at(-1).answer)].filter(Boolean).join('\n');break;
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
    default:roadmap.click(act,id,i);break;
  }
});
window.chrome.webview.addEventListener('message',event=>update(event.data));
send('init');
