// Live sources are owned by Rust. Only the current status and file links live here.
(() => {
  const ui = () => window.logbatClient;
  const el = id => document.getElementById(id);
  const esc = value => ui().escapeHTML(value);
  const actionButton = (label, command, style='plain') =>
    '<button type="button" class="'+style+'" data-capture="'+command+'">'+esc(label)+'</button>';
  const sources = new Map();
  const nextRules = [];
  let commands=[];
  let confirmedCommand=null;
  let triggerSession = null;
  let statusSession = null;
  let packageRevision = 0;
  let validatedDevice = null;
  const terminal = state => ['finished','failed','stopped'].includes(state);

  async function configure(kind) {
    statusSession = null;
    const config=await ui().api('captureConfig');
    const titles = {adb:'设备采集', command:'命令采集', file:'跟随本地文件'};
    const custom = config.adbPath !== 'adb' ? config.adbPath : '';
    const storage = `<label class="field"><span>保存目录</span><input type="text" id="liveDir" value="${esc(config.directory)}"></label>
      <div class="two"><label class="field"><span>文件夹前缀</span><input type="text" id="livePrefix" value="logbat"></label>
      <label class="field"><span>每卷行数（0 不分卷）</span><input id="livePart" type="number" min="0" value="100000"></label></div>`;
    const status = '<p id="liveError" role="status"></p>';
    const fields = {
      adb: `<div class="deviceRow">
          <span class="deviceGlyph">${ui().icon('Smartphone')}</span>
          <div class="deviceInfo">
            <select id="liveSerial" aria-label="设备"></select>${status}
          </div>
          ${actionButton('刷新','scanDevices')}
        </div>
        <div class="deviceOptions">
          <label class="field"><span>应用范围</span><select id="livePackage" multiple size="5"></select></label>
          <label><input type="checkbox" id="autoReconnect"> 断开后自动重连</label>
        </div>
        <details class="captureSettings">
          <summary>高级设置</summary>
          <div class="devicePath"><label class="field"><span>ADB 路径</span>
            <input type="text" id="adbProgram" value="${esc(custom)}" placeholder="${config.bundledAdb?'内置 ADB':'系统 ADB'}"></label>
            ${actionButton('恢复默认','resetAdb','subtle')}</div>
          ${storage}
        </details>`,
      command:'<label class="field"><span>程序路径</span><input id="liveProgram" type="text"></label><label class="field"><span>参数（每行一个）</span><textarea id="liveArgs" class="expr" rows="3"></textarea></label>'+storage+status,
      file:'<label class="field"><span>本机文件路径</span><input id="livePath" type="text"></label>'+status
    };
    const body = '<div id="liveConfig" data-kind="'+kind+'">'+fields[kind]+'</div>';
    const cancel = kind==='adb' ? ui().button('取消','close') : '';
    ui().showDialog(titles[kind], body, cancel+actionButton('开始','start','primary'));
    if(kind==='adb'){
      el('adbProgram').dataset.saved=config.adbPath;
      await scanDevices();
    }
  }
  function invalidateDevice() {
    validatedDevice=null;
    const startButton=document.querySelector('[data-capture=start]');
    if(startButton) startButton.disabled=true;
    return ++packageRevision;
  }
  async function scanDevices(){
    const revision=invalidateDevice(),input=el('adbProgram'),path=input.value.trim()||'adb';
    const current=()=>revision===packageRevision && el('adbProgram')===input;
    el('liveSerial').replaceChildren();
    el('livePackage').replaceChildren();
    el('liveConfig').dataset.scanning='true';
    el('liveError').textContent='正在查找设备…';
    try {
      if (input.dataset.saved !== path) {
        await ui().api('prefsSet',{key:'adbPath',value:path});
        input.dataset.saved=path;
      }
      if(!current())return;
      const result=await ui().api('devices',{adbPath:path});
      if(!current())return;
      delete el('liveConfig').dataset.scanning;
      const labels = {unauthorized:'未授权', offline:'离线', recovery:'恢复模式'};
      el('liveSerial').innerHTML=result.devices.map(d=>'<option value="'+esc(d.serial)+'" '+(d.state==='device'?'':'disabled')+'>'+esc([d.model?.replaceAll("_"," "),d.serial,d.state==="device"?"":labels[d.state]||d.state].filter(Boolean).join(' · '))+'</option>').join('');
      const available=result.devices.find(d=>d.state==='device');
      el('liveSerial').hidden = !available;
      if(!available){
        el('liveError').textContent=result.devices.some(d=>d.state==='unauthorized')
          ? '请解锁设备，允许 USB 调试。'
          : result.devices.length ? '设备离线，请重新连接后刷新。' : '请连接设备并开启 USB 调试。';
        return;
      }
      el('liveSerial').value=available.serial;
      await loadPackages();
    } catch(error) {
      if(current()){
        delete el('liveConfig').dataset.scanning;
        report(error);
      }
    }
  }
  async function loadPackages() {
    const revision=invalidateDevice(),input=el('adbProgram'),path=input.value.trim()||'adb';
    const select=el('liveSerial'),serial=select.value;
    const current=()=>revision===packageRevision && el('liveSerial')===select && select.value===serial;
    el('livePackage').replaceChildren();
    el('liveError').textContent='正在读取应用…';
    try {
      const result=await ui().api('packages',{serial,adbPath:path});
      if(!current()) return;
      const apps = el('livePackage');
      const options = [new Option('全部应用', '', true, true)];
      for (const pkg of result.packages) {
        const option = new Option(pkg.name, pkg.name);
        const processes = (pkg.processes || []).map(proc => proc.name + ' (' + proc.pid + ')');
        option.title = [pkg.name, 'UID ' + pkg.uid, ...processes].join(' · ');
        options.push(option);
      }
      apps.replaceChildren(...options);
      validatedDevice={input,path,serial};
      el('liveError').textContent=result.processError?'未读取到进程列表：'+result.processError:'';
      document.querySelector('[data-capture=start]').disabled=false;
    } catch(error) {if(current())report(error);}
  }

  async function start() {
    const kind=el('liveConfig').dataset.kind;
    const payload={kind,triggers:nextRules.map(r=>({...r})),linesPerPart:Number(el('livePart')?.value||0)};
    if(kind==='file') payload.path=el('livePath').value;
    if(kind==='command'){payload.program=el('liveProgram').value.trim();const args=el('liveArgs').value;payload.args=args?args.split(/\r?\n/):[];}
    if(kind!=='file'){payload.directory=el('liveDir').value;payload.prefix=el('livePrefix').value;}
    if(kind==='adb'){
      const device=validatedDevice;
      if(!device||device.input!==el('adbProgram')||device.path!==(device.input.value.trim()||'adb')||device.serial!==el('liveSerial').value)
        throw Error('请刷新设备及应用范围');
      payload.adbPath=device.path;payload.serial=device.serial;payload.packages=Array.from(el('livePackage').selectedOptions,o=>o.value).filter(Boolean);}
    const reconnect=kind==='adb'&&el('autoReconnect').checked;
    return openCapture(payload,reconnect);
  }
  async function openCapture(payload,reconnect=false,displayName=null) {
    const kind=payload.kind;
    const result=await ui().api('captureOpen',payload);
    const source={session:result.session,name:displayName||result.name,kind,reconnect,interrupted:null,lastGap:null,
      status:{state:'running',volumes:[],revision:0},timer:0,retryTimer:0,retryDelay:1000,volumeStart:null};
    sources.set(result.session,source);
    nextRules.length=0;
    ui().closeDialog();
    ui().openSession([{id:null,name:source.name}],result);
    await poll(source);
  }

  function cancelReconnect(source) {
    source.reconnect=false;
    source.restartEpoch=(source.restartEpoch||0)+1;
    clearTimeout(source.retryTimer);
    source.retryTimer=0;
  }
  function canReconnect(source) {
    return source.reconnect && sources.has(source.session) &&
      ['failed','finished'].includes(source.status.state) && !source.status.pendingBytes;
  }
  async function restart(source,automatic=false) {
    if(!sources.has(source.session)||source.restarting||(automatic&&!canReconnect(source)))return;
    const epoch=source.restartEpoch||0;
    source.restarting=true;
    clearTimeout(source.retryTimer);source.retryTimer=0;
    try {
      const result=await ui().api('captureRestart',{session:source.session,revision:source.status.revision});
      if(!sources.has(source.session)||(source.restartEpoch||0)!==epoch)return;
      source.restartAt=Date.now();
      if(automatic)source.retryDelay=Math.min(30000,source.retryDelay*2);
      source.volumeStart=null;
      source.status={...source.status,...result};
      if(source.kind==='adb'){
        source.processes=null;
        ui().captureFormat(source.session,source.status.logcatFormat||'threadtime');
      }
      await poll(source);
    } finally {source.restarting=false;}
    if(canReconnect(source))scheduleReconnect(source);
  }
  function scheduleReconnect(source) {
    if(!canReconnect(source)||source.retryTimer||source.restarting)return;
    source.interrupted ||= new Date().toLocaleTimeString();
    source.retryTimer=setTimeout(async()=>{
      source.retryTimer=0;
      try{await restart(source,true);}
      catch(error){
        if(!canReconnect(source))return;
        source.status.error=error.message;
        source.retryDelay=Math.min(30000,source.retryDelay*2);
        scheduleReconnect(source);
        if(statusSession===source.session&&el('liveResult'))renderStatus(source);
      }
    },source.retryDelay);
  }
  async function poll(source,stop=false) {
    if(stop)cancelReconnect(source);
    clearTimeout(source.timer);
    const revision=(source.pollRevision||0)+1;
    source.pollRevision=revision;
    let failed=false, active=false;
    try {
      const status=await ui().api(stop?'captureStop':'captureStatus',{session:source.session,volumeStart:source.volumeStart});
      if(!sources.has(source.session)||source.pollRevision!==revision) return;
      const prior=source.status;source.status=status;
      active=status.total>prior.total && ui().following(source.session);
      if(source.restartAt && (status.offset>0 || (status.state==='running'&&Date.now()-source.restartAt>=10000))){
        if(source.interrupted){
          source.lastGap=source.interrupted+' 至 '+new Date().toLocaleTimeString()+'，期间缺失行数未知';
          source.interrupted=null;
        }
        source.retryDelay=1000;source.restartAt=null;
      }
      if(source.kind==='adb'&&['failed','finished'].includes(status.state)&&!status.pendingBytes){
        source.interrupted ||= new Date().toLocaleTimeString();
        scheduleReconnect(source);
      }
      if(prior.total!==status.total||prior.matched!==status.matched||prior.offset!==status.offset)
        await ui().refresh(source.session,status.total,status.matched);
      else if(prior.state!==status.state && selected()===source) ui().renderStatus();
      if(statusSession===source.session&&el('liveResult')) renderStatus(source);
    }catch(err){failed=true;ui().notify(err.message);}
    finally{
      if(sources.has(source.session)&&source.pollRevision===revision&&!terminal(source.status.state))
        source.timer=setTimeout(()=>poll(source),failed?2500:active?180:600);
    }
  }

  async function lookupProcesses(source,show=false){
    if(!source||source.kind!=='adb'||source.processLookup)return;
    source.processLookup=true;
    try{
      const result=await ui().api('captureProcesses',{session:source.session});
      if(!sources.has(source.session))return;
      source.processes=result.processes;
      ui().refreshProcesses(source.session);
      if(show&&statusSession===source.session&&el('liveResult'))renderStatus(source);
    }finally{source.processLookup=false;}
  }
  function selected() {
    return sources.get(ui().activeSession());
  }
  const labels={finished:'输入已结束',running:'接收中',failed:'采集失败',paused:'已暂停',blocked:'等待处理',stopped:'已停止'};
  function renderStatus(source) {
    const status=source.status;
    const rows=(status.volumes||[]).map(v=>'<div class="listrow"><span>'+esc(v.directory)+' / '+esc(v.name)+'</span><span>'+esc(v.bytes)+' B</span><a href="'+esc(v.download)+'" download="'+esc(v.name)+'">下载</a></div>').join('');
    const actions=[];
    if(status.state==='blocked')actions.push(actionButton('重试待写入批次','retry'));
    if(status.state==='paused')actions.push(actionButton('恢复接收','retry'));
    if(status.state==='running')actions.push(actionButton('暂停接收','pause'));
    if(!terminal(status.state)||source.reconnect)actions.push(actionButton('停止接收','stop','danger'));
    if(terminal(status.state)&&!source.reconnect&&!status.pendingBytes){
      if(source.kind==='file')actions.push('<p class="hint">重新读取会保留已有日志，并从文件开头追加。</p>');
      actions.push(actionButton(source.kind==='file'?'从头重新读取':'重新开始','restart'));
    }
    if(source.kind==='adb'){
      actions.push(actionButton('刷新进程列表','showProcesses'));
      if(status.state==='running'){
        const format=status.logcatFormat==='time'?'threadtime':'time';
        actions.push(actionButton('切换为 logcat -v '+format,'logcat:'+format));
        actions.push('<p class="hint">切换格式会重新解析已有日志。</p>');
      }
    }
    if(status.volumeStart>0)actions.push(actionButton('较早分卷','earlier'));
    if(status.volumeStart+100<status.volumeCount)actions.push(actionButton('较新分卷','later'));
    const changes={rotated:'文件已轮转',truncated:'文件已截短',rewritten:'文件内容已改写'};
    const change=changes[status.change];
    const progress=source.interrupted?'连接中断于 '+source.interrupted+(source.reconnect?'，等待原设备重新连接':''):source.lastGap;
    // Status polling must not close the process list or steal keyboard focus.
    const update=(id,html)=>{
      const node=el(id);
      if(node.lastHTML===html)return;
      node.innerHTML=html;
      node.lastHTML=html;
    };
    update('liveProgress','<strong>'+esc(labels[status.state]||status.state)+'</strong><p>'+esc(source.name)+' · 已读 '+esc(status.offset||0)+' 字节</p>'+(change?'<p>'+esc(change)+' · 第 '+esc(status.generation)+' 代</p>':'')+(progress?'<p>'+esc(progress)+'</p>':'')+(status.error?'<p class="error">'+esc(status.error)+'</p>':'')+(status.directory?'<p class="hint">采集目录　'+esc(status.directory)+'</p>':''));
    update('liveActions',actions.join(' '));
    const details=el('liveProcesses');
    details.hidden=!source.processes;
    if(details.rows!==source.processes){
      details.rows=source.processes;
      if(source.processes){
        details.querySelector('summary').textContent='设备进程（'+source.processes.length+'）';
        details.querySelector('div').innerHTML=source.processes.map(p=>
          '<div class="listrow"><span>'+esc(p.name)+'</span><span>'+esc(p.user)+' · PID '+esc(p.pid)+'</span></div>'
        ).join('');
      }
    }
    update('liveVolumes',rows);
  }
  function showStatus(source) {
    if(!source){ui().notify('请先选择采集任务的标签页');return;}
    statusSession=source.session;
    ui().showDialog('采集状态',
      '<div id="liveResult"><div id="liveProgress"></div><div id="liveActions"></div>'+
      '<details id="liveProcesses" hidden><summary></summary><div></div></details>'+
      '<div id="liveVolumes"></div></div>',actionButton('完成','dismiss'));
    renderStatus(source);
  }
  async function triggerDialog(session=ui().activeSession()) {
    triggerSession=session;
    const state=session?await ui().api('triggers',{session}):{rules:nextRules,jobs:[]};
    const rules=state.rules.map((r,i)=>'<div class="listrow"><span>'+esc(r.name)+'<small>'+esc(r.pattern)+'</small></span><span>'+
      (session?actionButton(r.on?'停用':'启用','toggleRule:'+r.id+':'+(r.on?'0':'1')):'')+
      actionButton('删除','removeRule:'+(session?r.id:i))+'</span></div>').join('');
    const jobs=state.jobs.slice(-12).map(j=>'<div class="listrow"><b>原行 '+esc(j.row)+'</b><span>'+esc(j.state)+' '+esc(j.error||'')+'</span></div>').join('');
    ui().showDialog('触发器',
      '<div id="triggerForm">'+(session?'':'<p class="hint">规则在下次开始采集时生效。</p>')+rules+
      '<label class="field"><span>名称</span><input id="ruleName" type="text"></label>'+
      '<label class="field"><span>正则表达式</span><input id="rulePattern" class="expr" type="text"></label>'+
      '<label><input id="ruleOnce" type="checkbox" checked> 仅触发一次</label>'+
      '<label class="field"><span>匹配后</span><select id="ruleAction"><option value="record">记录匹配行</option><option value="shell">执行命令</option></select></label>'+
      '<label class="field" id="ruleCommandField" hidden><span>命令</span><input id="ruleCommand" type="text"></label>'+
      '<div class="insSection">最近执行记录</div>'+jobs+'<div id="liveError" role="status"></div></div>',
      actionButton('添加规则','createRule','primary')+actionButton('完成','dismiss'));
  }
  async function loadCommands() {
    const prefs=await ui().api('prefsGet',{key:'commands'});
    showCommands(prefs.values.commands);
  }
  function showCommands(values) {
    commands=Array.isArray(values)?values:[];
    let toolbar=el('savedCommandTools');
    if(!toolbar){
      toolbar=document.createElement('div');
      toolbar.id='savedCommandTools';toolbar.className='tg';
      document.querySelector('.toolstrip').appendChild(toolbar);
    }
    const pinned=commands.filter(c=>c.pinned);
    toolbar.hidden=pinned.length===0;
    toolbar.innerHTML=pinned.map(c=>'<button type="button" class="toolicon" data-capture="runCommand:'+esc(c.id)+'" aria-label="'+esc(c.name)+'" title="'+esc(c.name)+'">'+ui().icon('Terminal')+'</button>').join('');
  }
  async function commandDialog(editId=null) {
    await loadCommands();
    const editing=commands.find(c=>c.id===editId);
    const list=commands.map(c=>'<div class="listrow"><span>'+esc(c.name)+'</span><span>'+actionButton('运行','runCommand:'+c.id)+actionButton('编辑','editCommand:'+c.id)+actionButton('删除','deleteCommand:'+c.id)+'</span></div>').join('');
    const fields='<label class="field"><span>名称</span><input id="cmdName" value="'+esc(editing?.name||'')+'"></label><label class="field"><span>程序路径</span><input id="cmdProgram" value="'+esc(editing?.program||'')+'"></label><label class="field"><span>参数（每行一个）</span><textarea id="cmdArgs" rows="3">'+esc((editing?.args||[]).join('\n'))+'</textarea></label><label><input type="checkbox" id="cmdPinned" '+(editing?.pinned?'checked':'')+'> 固定到工具栏</label><p id="liveError" role="status"></p>';
    ui().showDialog('常用命令',list+fields,actionButton('保存命令','saveCommand:'+(editing?.id||''),'primary')+actionButton('完成','dismiss'));
  }
  async function editCommand(cmd,id){
    if(cmd==='editCommand')return commandDialog(id);
    if(cmd==='runCommand'){
      const selected=commands.find(c=>c.id===id);
      if(!selected)return;
      confirmedCommand=structuredClone(selected);
      ui().showDialog('运行 '+selected.name,'<pre>'+esc([selected.program,...selected.args].join('\n'))+'</pre><p id="liveError" role="status"></p>',actionButton('取消','dismiss')+actionButton('运行','confirmCommand:'+id,'primary'));
      return;
    }
    if(cmd==='confirmCommand'){
      await loadCommands();
      const selected=commands.find(c=>c.id===id);
      if(!selected||!confirmedCommand||JSON.stringify(selected)!==JSON.stringify(confirmedCommand))throw Error('命令已改变，请重新确认');
      confirmedCommand=null;
      return openCapture({kind:'command',program:selected.program,args:selected.args,prefix:'logbat',linesPerPart:100000,triggers:nextRules.map(r=>({...r}))},false,selected.name);
    }
    const remaining=commands.filter(c=>c.id!==id);
    if(cmd==='saveCommand'){
      const name=el('cmdName').value.trim(),program=el('cmdProgram').value.trim(),value=el('cmdArgs').value;
      if(!name||!program)throw Error('请填写名称和程序路径');
      remaining.push({id:id||crypto.randomUUID(),name,program,args:value?value.split(/\r?\n/):[],pinned:el('cmdPinned').checked});
    }
    await ui().api('prefsSet',{key:'commands',value:remaining});
    await commandDialog();
  }
  function report(error){
    if(el('dlg').open && el('liveError'))el('liveError').textContent=error.message;
    else ui().notify(error.message);
  }
  document.addEventListener('input',e=>{if(e.target.id==='adbProgram'){invalidateDevice();delete el('liveConfig').dataset.scanning;el('liveSerial').replaceChildren();el('livePackage').replaceChildren();el('liveError').textContent='请刷新设备以使用所填路径';}});
  document.addEventListener('change',e=>{if(e.target.id==='liveSerial')loadPackages().catch(report);if(e.target.id==='ruleAction')el('ruleCommandField').hidden=e.target.value!=='shell';});
  document.addEventListener('click',async e=>{
    const button=e.target.closest('[data-capture]');if(!button)return;
    const cmd=button.dataset.capture;button.disabled=true;
    try{
      if(cmd==='resetAdb'){el('adbProgram').value='';await scanDevices();}
      if(cmd==='scanDevices')await scanDevices();
      if(cmd==='showProcesses')await lookupProcesses(sources.get(statusSession),true);
      if(cmd.startsWith('logcat:')){
        const source=sources.get(statusSession);
        try{
          const logcatFormat=cmd.split(':')[1];
          await ui().api('captureSwitchFormat',{session:source.session,revision:source.status.revision,logcatFormat});
          source.processes=null;
          ui().captureFormat(source.session,logcatFormat);
        }finally{await poll(source);}
      }
      if(/^(edit|run|confirm|save|delete)Command:/.test(cmd))await editCommand(...cmd.split(':'));
      if(cmd==='createRule'){
        const r={name:el('ruleName').value.trim(),pattern:el('rulePattern').value,once:el('ruleOnce').checked,caseOn:false,regex:true,action:el('ruleAction').value};
        if(!r.name||!r.pattern)throw Error('填写名称和正则表达式');
        if(r.action==='shell'){r.script=el('ruleCommand').value.trim();if(!r.script)throw Error('填写要执行的命令');}
        if(triggerSession)await ui().api('triggerAdd',{...r,session:triggerSession});else nextRules.push(r);
        await triggerDialog(triggerSession);
      }
      if(cmd.startsWith('toggleRule:')){
        const [,id,on]=cmd.split(':');
        await ui().api('triggerSet',{session:triggerSession,id:Number(id),on:on==='1'});await triggerDialog(triggerSession);
      }
      if(cmd.startsWith('removeRule:')){
        const id=Number(cmd.split(':')[1]);if(triggerSession)await ui().api('triggerDelete',{session:triggerSession,id});else nextRules.splice(id,1);
        await triggerDialog(triggerSession);
      }
      if(cmd==='retry'||cmd==='pause'){const source=sources.get(statusSession);await ui().api(cmd==='retry'?'captureResume':'capturePause',{session:source.session});await poll(source);}
      if(cmd==='restart')await restart(sources.get(statusSession));
      if(cmd==='earlier'||cmd==='later'){const source=sources.get(statusSession);
        source.volumeStart=cmd==='earlier'?Math.max(0,source.status.volumeStart-100):Math.min(source.status.volumeStart+100,Math.max(0,source.status.volumeCount-100));
        await poll(source);}
      if(cmd==='start') await start();
      if(cmd==='stop'){const source=sources.get(statusSession);if(source){await poll(source,true);showStatus(source);}}
      if(cmd==='dismiss'){statusSession=null;ui().closeDialog();}
    }catch(error){report(error);}finally{button.disabled=cmd==='start'&&el('liveConfig')?.dataset.kind==='adb'&&!validatedDevice;}
  });
  window.logbatCapture={
    showCommands,
    statusLabel:()=>labels[selected()?.status.state] || '采集',
    async action(cmd) {
      try{
        const kind={capture:'adb',command:'command',followfile:'file'}[cmd];
        if(kind)await configure(kind);
        else if(cmd==='stop'){const source=selected();if(source)await poll(source,true);showStatus(source);}
        else if(cmd==='captureStatus')showStatus(selected());
        else if(cmd==='triggers')await triggerDialog();
        else if(cmd==='commands')await commandDialog();
        else if(cmd==='processes')await lookupProcesses(selected());
      }catch(error){report(error);}
    },
    async beforeClose(session) {
      const source=sources.get(session);if(!source)return true;
      if(!terminal(source.status.state)||source.reconnect){
        if(!confirm('停止采集并关闭 '+source.name+'？'))return false;
        await poll(source,true);
        if(!terminal(source.status.state))return false;
      }
      return true;
    },
    afterClose(session){
      const source=sources.get(session);if(!source)return;
      cancelReconnect(source);clearTimeout(source.timer);sources.delete(session);
    }
  };
})();
