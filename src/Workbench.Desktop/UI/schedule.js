'use strict';
const roadmap=(()=>{
  let section='list', filter='all', search='', version=0, editing=null, importing=null, question=null, returned=null;
  const names={todo:'未开始',active:'进行中',blocked:'阻塞',done:'已完成'};
  const styles={todo:'queued',active:'running',blocked:'failed',done:'accepted'};
  const now=()=>{const d=new Date();return new Date(+d-d.getTimezoneOffset()*60000).toISOString().slice(0,10)};
  const time=v=>new Date(v).toLocaleString('zh-CN',{month:'numeric',day:'numeric',hour:'2-digit',minute:'2-digit'});
  const items=()=>project().schedule.items;
  const findGoal=id=>project().goals.find(g=>g.id===id);
  const finished=()=>project().goals.filter(g=>result(g)?.state==='done');
  const questions=()=>project().goals.flatMap(g=>g.questions.map((q,i)=>({g,q,i})));
  const unanswered=g=>g.questions.filter(q=>!q.decisions.length).length;
  const final=m=>m.state==='done'&&!m.recheck;
  function risks(m,map,today){
    const issues=[];
    if(m.recheck)issues.push('排期需复核');
    if(m.blocker)issues.push(m.blocker);
    const dep=m.depends.map(id=>map.get(id));
    if(m.due&&dep.some(d=>d.due>m.due))issues.push('前置截止更晚');
    if(!final(m)&&m.due&&m.due<today)issues.push('已逾期');
    if(dep.some(d=>!final(d)))issues.push('等待前置事项');
    const origin=findGoal(m.goalId);
    if(origin&&m.sourceJob&&result(origin)?.id!==m.sourceJob)issues.push('来源已更新');
    return issues;
  }
  function reset(){section='list';filter='all';search=''}
  function rows(){
    const list=items(), map=new Map(list.map(m=>[m.id,m])),today=now();
    const shown=list.map(m=>({m,risks:risks(m,map,today)})).filter(({m,risks})=>{
      const match=filter==='all'||filter==='done'&&final(m)||filter==='risk'&&risks.length||
        filter==='todo'&&!final(m)||filter==='due'&&!m.due&&!final(m);
      return match&&[m.name,m.owner,m.evidence,m.blocker,'#'+m.id].join(' ').toLowerCase().includes(search.trim().toLowerCase());
    }).sort((a,b)=>(a.m.due||'9999').localeCompare(b.m.due||'9999')||a.m.id-b.m.id);
    $('#planRows').innerHTML=shown.map(({m,risks})=>`<button data-do="editMilestone" data-id="${m.id}" class="msRow">
      <span class="msNumber">#${m.id}</span><span class="msSubject"><b>${esc(m.name)}</b>
        ${m.depends.length?`<small title="${esc(m.depends.map(id=>map.get(id).name).join('、'))}">依赖 ${m.depends.map(n=>'#'+n).join('、')}</small>`:''}
        ${risks.length?`<small class="msAlert" title="${esc(risks.join(' · '))}">${esc(risks.join(' · '))}</small>`:''}</span>
      <span>${esc(m.owner||'待确认')}</span><span class="${m.due&&m.due<today&&!final(m)?'msAlert':''}">${m.due||'待确认'}</span>
      <span>${pill(m.recheck?['review','需复核']:[styles[m.state],names[m.state]])}</span>${icon('next',15)}
    </button>`).join('')||'<p class="empty">没有符合条件的事项。</p>';
  }
  function show(){
    const p=project(),s=p.schedule,list=s.items,done=list.filter(final).length;
    const map=new Map(list.map(m=>[m.id,m])), today=now(), need=list.filter(m=>risks(m,map,today).length).length;
    const pending=questions().filter(x=>!x.q.decisions.length).length;
    const recent=s.history.slice().reverse(),available=finished();
    const lastFocus=document.activeElement?.id==='planSearch',cursor=$('#planSearch')?.selectionStart;
    const panes=[['list','里程碑'],['decisions','日期核对'+(pending?' · '+pending:'')],['history','变更记录']];
    $('#content').innerHTML=`<div class="page schedule">
      <div class="spread planTop"><h1>项目推进</h1><div class="row">
        ${btn('exportPlan','导出 Excel','file','outline',!list.length&&!questions().length?'disabled':'')}
        ${btn('pickDeliverable','从成果导入','down','outline',available.length?'':'disabled title="完成一个目标后可导入"')}
        ${btn('editMilestone','新增事项','plus','primary')}</div></div>
      <p class="subtitle">${esc(p.name)} · ${p.goals.length} 个目标，${p.goals.filter(g=>g.accepted).length} 个已验收</p>
      <div class="panel planStats">
        <div class="msProgress"><div class="spread"><b>项目进度</b><span>${done} / ${list.length} 项已完成</span></div>
          <progress max="${list.length||1}" value="${done}"></progress></div>
        ${[['risk','需关注',need],['due','待排期',list.filter(m=>!m.due&&!final(m)).length],['done','已完成',done]].map(([k,label,n])=>
          `<button data-do="planFilter" data-id="${k}"><b>${n}</b><small>${label}</small></button>`).join('')}
      </div>
      <div class="tabs">${panes.map(([id,name])=>btn('planSection',name,'',section===id?'on':'',`data-id="${id}"`)).join('')}</div>
      ${section==='list'?list.length?`<div class="spread planTools">
        <div class="msFilters">${[['all','全部'],['todo','未完成'],['risk','需关注'],['due','待排期'],['done','已完成']].map(([id,label])=>btn('planFilter',label,'',filter===id?'picked':'',`data-id="${id}"`)).join('')}</div>
        <input id="planSearch" type="search" placeholder="搜索事项、负责人或依据" value="${esc(search)}"></div>
        <div class="panel msTable">
        <div class="msRow msHead"><span>编号</span><span>事项与依赖</span><span>负责人</span><span>截止日期 ↑</span><span>状态</span></div>
        <div id="planRows"></div></div>`:
        `<div class="panel blankPlan">${icon('calendar',32)}<h2>安排第一个里程碑</h2>
        <p>添加事项，或把团队交付的行动清单转成可跟踪的项目计划。</p>
        ${available.length?btn('pickDeliverable','选择一份成果','file','primary'):btn('newGoal','让团队制定计划','arrow','outline')}</div>`:
        section==='decisions'?p.goals.filter(g=>g.questions.length).map(g=>`<h3 class="decisionTitle">${esc(g.title)}</h3>${questionCards(g)}`).join('')||
        '<div class="empty">导入含有不同交付、上线或验收日期的资料后，可在这里核对。</div>':
        `<div class="panel changes">${recent.map(h=>`<div><span>${time(h.at)}</span><b>#${h.id}</b><span>${esc(h.description)}</span></div>`).join('')||'<p class="empty">暂无变更记录</p>'}</div>`}
    </div>`;
    if($('#planRows')){
      rows();
      $('#planSearch').oninput=e=>{search=e.target.value;rows()};
      if(lastFocus){$('#planSearch').focus({preventScroll:true});$('#planSearch').setSelectionRange(cursor,cursor)}
    }
  }

  function questionCards(g){
    return g.questions.map((q,i)=>{
      const decision=q.decisions.at(-1);
      return `<div class="questionBox spread">
        <div>${pill(decision?['done','已核对']:['review','待确认'])}
        <b>${esc(q.topic)}</b><p>${decision?esc(decision.answer):esc([...new Set(q.claims.map(c=>c.date))].join(' 或 '))}</p></div>
        ${btn('reviewDate',decision?'查看记录':'核对原文','search','outline',`data-id="${g.id}" data-i="${i}"`)}
      </div>`;
    }).join('');
  }
  function reviewDate(id,i){
    const g=findGoal(id), q=g.questions[i], refs=sources(g),last=q.decisions.at(-1);
    question={goalId:id,jobId:i,version:q.decisions.length};
    dialog('核对'+esc(q.topic),`<p>本地识别出不同日期，可能指向不同事项。请对照原文判断。决定会保存在项目和导出文件中，不会自动发送给模型。</p>
      <div class="dateSources">${q.claims.map((c,j)=>`<div><div class="spread"><b>${esc(c.date)} · ${esc(c.source)}</b>
        ${g.accepted?'':btn('useDate','采用这个日期','','flat',`data-i="${j}"`)}</div>
        <pre>${esc(refs[c.source.slice(1)])}</pre></div>`).join('')}</div>
      ${last?`<details><summary>决定记录（${q.decisions.length}）</summary>${q.decisions.map(d=>`<p>${time(d.at)}　${esc(d.answer)}</p>`).join('')}</details>`:''}
      ${g.accepted?`<p>已验收 · ${esc(last?.answer)}</p>`:`<label>本次决定<textarea id="answer" rows="2" maxlength="500" placeholder="选择一个日期，或说明各个日期的实际含义">${esc(last?.answer)}</textarea></label>`}
      <p id="planError" role="alert"></p>`,g.accepted?'':'saveDecision','记录决定');
    $('#modal').className='msDialog';
  }
  function edit(id){
    const s=project().schedule;
    const m=s.items.find(m=>m.id===id)||{id:0,name:'',owner:'',due:'',state:'todo',goalId:'',depends:[],blocker:'',evidence:''};
    editing=m;version=s.version;
    const g=findGoal(m.goalId);
    const affected=new Set([m.id]);
    let count;
    do{
      count=affected.size;
      s.items.filter(x=>x.depends.some(n=>affected.has(n))).forEach(x=>affected.add(x.id));
    }while(count!==affected.size);
    const downstream=s.items.filter(x=>x.id!==m.id&&affected.has(x.id));
    const options=s.items.filter(x=>!affected.has(x.id));
    const original=g?.jobs.find(j=>j.id===m.sourceJob);
    dialog(m.id?'编辑事项 #'+m.id:'新增事项',`
      ${m.recheck?'<p class="warning">前置事项已调整。请核对日期和依赖，保存后确认这项排期。</p>':''}
      <label>事项名称<input id="msName" maxlength="200" value="${esc(m.name)}" placeholder="例如，完成试点联调"></label>
      <div class="grid msForm">
        <label>负责人<input id="msOwner" list="msTeam" maxlength="100" placeholder="待确认" value="${esc(m.owner)}"></label>
        <datalist id="msTeam">${project().team.members.map(x=>opt(x.name,x.name)).join('')}</datalist>
        <label>截止日期<input id="msDue" type="date" value="${m.due}"></label>
        <label>状态<select id="msState">${Object.entries(names).map(([k,name])=>opt(k,name,m.state)).join('')}</select></label>
      </div>
      <label id="blockerBox">阻塞原因<input id="msBlocker" maxlength="500" value="${esc(m.blocker)}"></label>
      ${original?`<div class="msOrigin"><div class="spread"><strong>成果 #${original.id} · 第 ${m.sourceRow} 行</strong>${btn('sourceGoal','打开目标','next','flat',`data-id="${g.id}"`)}</div>
        <small>${esc(g.title)}</small><details><summary>查看导入时的成果</summary><pre>${esc(original.output)}</pre></details></div>`:
        `<label>关联目标<select id="msGoal">${opt('','独立事项',m.goalId)}${project().goals.map(x=>opt(x.id,x.title,m.goalId)).join('')}</select></label>`}
      ${options.length?`<details class="dependencies" ${m.depends.length?'open':''}><summary>前置事项 · <span id="depCount">${m.depends.length}</span></summary>
        <div>${options.map(d=>`<label><input type="checkbox" name="prereq" value="${d.id}" ${m.depends.includes(d.id)?'checked':''}>
          <span>#${d.id}　${esc(d.name)}</span><small>${d.due||'日期待确认'}</small></label>`).join('')}</div></details>`:''}
      <p id="msImpact"></p>
      <label>验收依据或资料编号<textarea id="msEvidence" rows="2" maxlength="2000" placeholder="完成时必填，可记录验收记录、原文位置或 [S1]">${esc(m.evidence)}</textarea></label>
      <div id="msRefs"></div>
      <p id="planError" role="alert"></p>`,'saveMilestone',m.recheck?'确认排期并保存':'保存事项');
    $('#modal').className='msDialog';
    if(m.id)$('#modal .actions').insertAdjacentHTML('afterbegin',btn('removeMilestone','移除事项','trash','flat danger',downstream.length?'disabled title="请先解除其他事项对它的依赖"':''));
    function updateForm(){
      $('#blockerBox').hidden=$('#msState').value!=='blocked';
      const selection=prereqs(),due=$('#msDue').value;
      if($('#depCount'))$('#depCount').textContent=selection.length;
      const alerts=[];
      if(due&&s.items.some(x=>selection.includes(x.id)&&x.due>due))alerts.push('有前置事项的截止日期更晚。');
      if(downstream.length&&(due!==m.due||selection.join()!==m.depends.join()||m.state==='done'&&$('#msState').value!=='done'))
        alerts.push('将标记 '+downstream.length+' 个后续事项待复核，不会自动改期。'+downstream.slice(0,4).map(x=>'#'+x.id+' '+x.name).join('、'));
      $('#msImpact').textContent=alerts.join(' ');$('#msImpact').hidden=!alerts.length;
      const source=findGoal($('#msGoal')?.value??m.goalId);
      $('#msRefs').innerHTML=source?Object.entries(sources(source)).filter(([n])=>$('#msEvidence').value.includes('[S'+n+']'))
        .map(([n,x])=>`<details><summary>原文快照 · S${n}</summary><pre>${esc(x)}</pre></details>`).join(''):'';
    }
    $('#modal').oninput=updateForm;updateForm();
  }
  const prereqs=()=>[...document.querySelectorAll('[name=prereq]:checked')].map(el=>Number(el.value));
  function save(){
    const value=id=>$('#ms'+id).value.trim();
    const item={id:editing.id,name:value('Name'),owner:value('Owner'),state:value('State'),due:value('Due'),
      goalId:$('#msGoal')?.value??editing.goalId,depends:prereqs(),evidence:value('Evidence'),blocker:value('Blocker')};
    if(!item.name)return error('请填写事项名称。');
    submit('milestone',{item,version});
  }

  function pick(){
    dialog('从成果导入',`<p>选择一个已完成汇总的目标，下一步可以勾选要跟踪的行动项。</p>
      <div class="projectList">${finished().map(g=>btn('previewPlan',esc(g.title),'file','nav',`data-id="${g.id}"`)).join('')}</div>
      <p id="planError" role="alert"></p>`);
  }
  function preview(data){
    const g=findGoal(data.goalId);
    if(!g||!['goal','schedule'].includes(view))return;
    importing=data;version=project().schedule.version;
    const available=data.rows.length>data.imported.length;
    dialog('加入项目计划',`<p>${esc(g.title)} · 成果 #${data.jobId}</p>
      <div class="planImport">${data.rows.map((r,i)=>{
        const exists=data.imported.includes(i+1);
        return `<label><input type="checkbox" name="planRow" value="${i+1}" ${exists?'disabled':'checked'}>
          <span><b>#${i+1}　${esc(r[0])}</b>
          <small>${esc(r[1]||'负责人待确认')} · ${esc(r[2]||'日期待确认')} · 依赖 ${esc(r[4]||'无')}${exists?' · 已导入':''}</small>
          ${r[5]?`<small>依据　${esc(r[5])}</small>`:''}</span></label>`;
      }).join('')||'<p>未找到标准行动表，可以在项目推进中手动添加事项。</p>'}</div>
      <p>请一起选择所需的前置行。没有完整年月日的事项会进入待排期，完成状态需你核实。已经导入的版本会保留。</p>
      <p id="planError" role="alert"></p>`,available?'importPlan':'scheduleFromModal',available?'加入项目计划':'查看项目计划');
    $('#modal').className='msDialog';
  }
  function rework(id){
    const g=goal(),j=g.jobs[id-1],affected=new Set([id]);
    for(const step of g.jobs)
      if(['review','work','summary'].includes(step.step)&&!g.jobs.some(other=>other.replaces===step.id)&&step.depends.some(n=>affected.has(n)))
        affected.add(step.id);
    returned={jobId:id,version:result(g).id};
    dialog('退回单项',`<p>#${id}　${esc(j.owner)} · ${esc(j.title)}</p>
      <p>本次会重新执行 ${affected.size} 个步骤，包括相关复核、依赖任务及负责人汇总。其他成员已完成的工作会复用。原成果仍可查看。</p>
      <label>修改意见<textarea id="workFeedback" maxlength="2000" rows="3" placeholder="指出缺少的证据或需要修正的地方"></textarea></label>
      <p id="planError" role="alert"></p>`,'sendRework','退回并重新汇总');
  }
  function error(message){
    if(!$('#planError'))return false;
    $('#planError').textContent=message;
    $('#modal').querySelectorAll('[data-submitting]').forEach(b=>{b.disabled=false;delete b.dataset.submitting});
    return true;
  }
  function submit(action,data){
    $('#modal').querySelectorAll('.actions button:not([disabled])').forEach(b=>{b.disabled=true;b.dataset.submitting='1'});
    send(action,data);
  }
  function changed(action){
    if($('#modal').open)$('#modal').close();
    if(action==='importPlan'){reset();navigate('schedule',pid);return}
    if(action==='rework')tab='board';
    if(action==='milestone'||action==='removeMilestone')reset();
    render(false);
  }
  function click(act,id,i){
    switch(act){
      case 'schedule':reset();navigate('schedule',pid);break;
      case 'scheduleFromModal':$('#modal').close();reset();navigate('schedule',pid);break;
      case 'planSection':section=id;show();break;
      case 'planFilter':section='list';filter=id;show();break;
      case 'pickDeliverable':pick();break;
      case 'previewPlan':{
        const g=id?findGoal(id):goal();
        send('previewPlan',{goalId:g.id,jobId:result(g).id});break;
      }
      case 'importPlan':{
        const rows=[...document.querySelectorAll('[name=planRow]:checked')].map(el=>Number(el.value));
        if(!rows.length)return error('请勾选至少一行。');
        submit('importPlan',{goalId:importing.goalId,jobId:importing.jobId,rows,version});break;
      }
      case 'editMilestone':edit(Number(id));break;
      case 'saveMilestone':save();break;
      case 'removeMilestone':
        if(confirm('移除「'+editing.name+'」？团队原成果会保留。'))submit('removeMilestone',{item:editing,version});break;
      case 'reviewDate':reviewDate(id,Number(i));break;
      case 'useDate':{
        const c=findGoal(question.goalId).questions[question.jobId].claims[Number(i)];
        $('#answer').value='以 '+c.date+' 为准 ['+c.source+']';$('#answer').focus();break;
      }
      case 'saveDecision':submit('decide',{...question,text:$('#answer').value.trim()});break;
      case 'rework':rework(Number(id));break;
      case 'sendRework':submit('rework',{...returned,text:$('#workFeedback').value.trim()});break;
      case 'sourceGoal':$('#modal').close();navigate('goal',pid,id);tab='result';showGoal();break;
      case 'exportPlan':
        if(confirm('导出本项目的里程碑、日期核对记录及各目标的编号资料快照？'))send('projectExcel');break;
    }
  }
  return {show,questionCards,unanswered,preview,error,changed,click,reset};
})();
