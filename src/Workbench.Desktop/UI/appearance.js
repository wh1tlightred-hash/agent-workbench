const systemDark = window.matchMedia('(prefers-color-scheme: dark)');
const defaults = {mode:'system',background:'#e3eaf4',accent:'#007aff',tint:35,island:'follow'};
const backgrounds = {'雾蓝':'#e3eaf4','瓷白':'#ffffff','暖砂':'#f7e4c4','薄荷':'#b3e2d1','晴空':'#a9d8ff','丁香':'#d2baf5','蔷薇':'#ffc3cc'};
const accents = {'蓝色':'#007aff','紫色':'#8955d9','玫红':'#d72c66','橙色':'#da5b12','绿色':'#028764','石墨':'#565964'};
let appearance = {...defaults}, preview, lastNative;
function paint(){
  const a = preview ?? appearance, root=document.documentElement;
  const dark = a.mode==='dark'||(a.mode==='system'&&systemDark.matches);
  root.dataset.mode=dark?'dark':'light';
  root.style.setProperty('--accent',a.accent);
  root.style.setProperty('--hue',a.background);
  // Keep text readable even when the custom background is pure white or black.
  const rgb=a.background.slice(1).match(/../g).map(s=>parseInt(s,16));
  const brightness=(rgb[0]*.213+rgb[1]*.715+rgb[2]*.072)/255;
  const strength=dark?Math.min(.36,.12/Math.max(.01,brightness)):Math.min(.55,.11/Math.max(.01,1-brightness));
  root.style.setProperty('--tint',a.tint*strength+'%');
  const islandDark=a.island==='dark'||(a.island==='follow'&&dark);
  root.dataset.island=islandDark?'dark':'light';
  const key=dark+a.accent+islandDark;
  if(key!==lastNative){
    lastNative=key;
    send('windowTheme',{dark,islandDark,accent:a.accent});
  }
}
systemDark.addEventListener('change',paint);
function showAppearance(){
  const a=preview;
  const swatches=(colors,key)=>Object.entries(colors).map(([name,color])=>
    `<button data-do="color" data-key="${key}" data-color="${color}" title="${name}" aria-label="${name}" class="swatch" style="--ink:${color}"></button>`).join('');
  $('#content').innerHTML=`<div class="page appearance">
    <div class="spread"><h1>主题与外观</h1><div class="row">${btn('resetLook','恢复默认','','flat')}${btn('saveLook','保存外观','check','primary')}</div></div>
    <p class="subtitle">在这里预览更改。保存后，所有本地项目都会使用这套外观。</p>
    <div class="looks">${[['system','跟随系统'],['light','浅色'],['dark','深色']].map(([k,name])=>
      `<button data-do="mode" data-mode="${k}" class="look"><span class="sample ${k}"><i></i><i></i><i></i></span>${name}</button>`).join('')}</div>
    <div class="panel colors">
      <div class="spread"><div><h3>工作区背景</h3><p>选择预设色，或自定义颜色。</p></div>
      <div class="row">${swatches(backgrounds,'background')}<label class="spectrum" title="自定义背景色">${icon('plus',16)}
        <input id="custom" type="color" aria-label="自定义背景色" value="${a.background}"></label>
        <input id="hex" maxlength="7" value="${a.background}" aria-label="背景色 HEX" spellcheck="false"></div></div>
      <div class="spread"><h3>背景浓度</h3><div class="row"><input type="range" id="tint" aria-label="背景浓度" min="0" max="100" value="${a.tint}"><output id="percent"></output></div></div>
      <div class="spread"><div><h3>强调色</h3><p>用于按钮、选中项和进度条。</p></div><div class="row">${swatches(accents,'accent')}</div></div>
    </div>
    <div class="panel islandStyle spread">
      <div><h3>悬浮窗外观</h3><p>点击示例可预览展开状态。</p>
        <select id="islandMode" aria-label="悬浮窗外观">
          ${opt('follow','跟随工作台',a.island)}${opt('light','浅色',a.island)}${opt('dark','深色',a.island)}
        </select>
      </div>
      <button id="islandSample" aria-label="预览悬浮窗" aria-expanded="false">
        <span class="miniBar"><span class="miniRing">${icon('cube',16)}</span>
          <span class="miniTitle"><b>整理项目调研报告</b><small>3/5 步  ·  陈屿  ·  竞品分析</small></span>
          <b>执行中</b><span class="miniToggle">${icon('down')}</span>
        </span>
        <span class="miniExtra" hidden><span class="miniMetrics"><span><b>2</b>执行中</span><span><b>1</b>待验收</span><span><b>0</b>需处理</span></span>
          <span class="spread"><span>隐藏悬浮窗</span><b>打开工作台  ↗</b></span></span>
      </button>
    </div>
  </div>`;
  $('#islandMode').onchange=e=>choose('island',e.target.value);
  $('#islandSample').onclick=()=>{
    $('.miniExtra').hidden=!$('.miniExtra').hidden;
    $('#islandSample').setAttribute('aria-expanded',String(!$('.miniExtra').hidden));
    $('#islandSample').scrollIntoView({block:'nearest'});
  };
  $('#custom').oninput=e=>choose('background',e.target.value);
  $('#hex').oninput=e=>{
    const color=e.target.value.trim();
    const valid=/^#?[\da-f]{6}$/i.test(color);
    $('#hex').setAttribute('aria-invalid',String(!valid));
    $('[data-do=saveLook]').disabled=!valid;
    if(valid)choose('background','#'+color.replace('#','').toLowerCase());
  };
  $('#tint').oninput=e=>choose('tint',Number(e.target.value));
  syncLook();
}
function choose(key,value){
  preview[key]=value;
  settingsEdited=true;
  paint();
  syncLook();
}
function syncLook(){
  for(const b of document.querySelectorAll('.swatch,.look')){
    b.setAttribute('aria-pressed',String(b.dataset.mode ? preview.mode===b.dataset.mode : preview[b.dataset.key]===b.dataset.color));
  }
  if(document.activeElement!==$('#hex')){
    $('#hex').value=preview.background;
    $('#hex').removeAttribute('aria-invalid');
    $('[data-do=saveLook]').disabled=false;
  }
  $('#custom').value=preview.background;
  $('#percent').textContent=preview.tint+'%';
}
