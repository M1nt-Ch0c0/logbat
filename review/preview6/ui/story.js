// Render client captures at their original aspect ratio. Time is editorial.
const canvas = document.createElement('canvas');
const c = canvas.getContext('2d', {alpha:false});
const ink = '#203741', teal = '#14776e', muted = '#526f79';
const img = {};
let points, values;

async function setup(data) {
  points = data.points;
  values = data.values;
  await Promise.all(Object.entries(data.media).map(async ([id,src]) => {
    const item = new Image();
    item.src = src;
    await item.decode();
    img[id] = item;
  }));
}

function text(str,x,y,size,color=ink,weight=500,align='left') {
  c.fillStyle = color;
  c.font = weight+' '+size+'px "Liberation Sans","Noto Sans CJK SC",sans-serif';
  c.textAlign = align;
  c.textBaseline = 'middle';
  c.fillText(str,x,y);
}
function box(x,y,w,h,r,color) {
  if (w <= 0) return;
  c.fillStyle = color;
  c.beginPath();
  c.roundRect(x,y,w,h,r);
  c.fill();
}
function ease(t) {
  const u = Math.max(0,Math.min(1,t));
  return u*u*(3-2*u);
}
function brand(y, small=false) {
  const k = small ? 0.6 : 1;
  c.drawImage(img.logo,80,y-35*k,86*k,65*k);
  text('Logbat',80+100*k,y,68*k,ink,700);
}
function intro(t,end) {
  brand(107);
  text('筛出关键行，看清前后文。',80,206,49,ink,700);
  text(end ? 'github.com/M1nt-Ch0c0/logbat' : '桌面日志查看器     /     macOS  ·  Windows',82,297,27,teal,600);
  const dy = Math.sin(t*2.1)*7;
  c.drawImage(img.lake,660,23,780,332);
  c.drawImage(img.bat,660+14*(ease(t/1.4)-1),23+dy,780,332);
}
function chart(t) {
  text('40 万行日志，等多久能看到结果？',80,78,44,ink,700);
  text('Logbat Preview 6   /   其他工具',1360,78,26,muted,600,'right');
  values.forEach(([a,b],i)=>{
    const x = 80 + i*670;
    box(x,150,610,334,24,'#ffffff');
    text(i ? '切换到 INFO 及以上' : '打开文件',x+36,207,31,ink,700);
    const ratio = ((1-a/b)*100).toFixed(1);
    text('耗时减少 '+ratio+'%',x+570,207,24,teal,700,'right');
    const p = ease((t-0.45-i*1.65)/1.35);
    [a,b].forEach((n,j)=>{
      const y = 276+j*100;
      const col = j ? muted : teal;
      text(j?'其他工具':'Logbat',x+36,y,26,col,700);
      text(n.toLocaleString('en-US',{minimumFractionDigits:1,maximumFractionDigits:1})+' ms',
           x+570,y,28,col,700,'right');
      box(x+36,y+26,534,18,9,'#eff4f5');
      box(x+36,y+26,534*n/b*p,18,9,j?'#8ca5b0':'#31a793');
    });
  });
  text('Linux 同机窗口实测   ·   6 轮中位数   ·   两组分别以 其他工具 为基准，越短越快',80,545,25,muted);
}

const steps = [
  [3,'打开 40 万行支付日志','checkout.log'],
  [5.6,'在正文中输入 timeout','自动应用筛选'],
  [8.1,'14 条超时，选中订单 #1705','原行 150,007'],
  [10.2,'点击「在全文定位」','左侧筛选  /  右侧全文'],
  [12.3,'超时之后，重试成功了','原行 150,008 – 150,009'],
  [15.4,'只导出筛选结果的正文','14 条记录'],
  [18.3,'导出完成','14 条记录  ·  322 字节']
];
function pointer(t) {
  const keys = [[3,[760,520]],[4.1,points.start],[4.85,points.start],[6,points.open],
    [7.7,points.open],[8.9,points.filtered],[9.45,points.filtered],[10.3,points.select],
    [11.6,points.select],[12.6,[948,424]],[15,[948,424]],[16,points.export],
    [16.6,points.export],[17.6,points.dialog],[20,points.dialog]];
  const i = keys.findIndex(([at])=>at>t);
  const [a,[x,y]] = keys[i-1], [b,[xx,yy]] = keys[i];
  const p = ease((t-a)/(b-a));
  c.save();
  c.translate(x+(xx-x)*p,y+(yy-y)*p);
  for (const when of [4.3,6.15,9.1,10.8,16.2,18]) {
    const f=(t-when)/.55;
    if(f<0 || f>1) continue;
    c.strokeStyle='rgba(7,136,117,'+(1-f)+')';
    c.lineWidth=3;
    c.beginPath();
    c.arc(0,0,8+f*25,0,Math.PI*2);
    c.stroke();
  }
  const path = new Path2D('M0 0L2 23L8 17L13 27L18 24L13 15L22 15Z');
  c.lineJoin='round';
  c.strokeStyle='#fff';
  c.lineWidth=3;
  c.stroke(path);
  c.fillStyle=ink;
  c.fill(path);
  c.restore();
}
function demo(t) {
  const idx = steps.filter(([at])=>at<=t).length-1;
  const [,title,note] = steps[idx];
  text(title,80,61,36,ink,700);
  text(note,1360,61,25,teal,600,'right');
  box(79,114,1282,700,13,'#cadfdd');
  const shot = t<4.55?'start':t<6.4?'open':t<7.8?'key'+Math.floor((t-6.4)*5):
    t<9.24?'filtered':t<11?'select':t<15.4?'context':t<16.4?'export':t<18.15?'dialog':'saved';
  c.save();
  c.translate(80,115);
  c.beginPath();
  c.roundRect(0,0,1280,698,12);
  c.clip();
  const left = ease((t-5.15)/.76)-ease((t-9.98)/.76);
  const right = ease((t-11.95)/.94)-ease((t-14.56)/.82);
  const zoom = 1+.56*left+.84*right;
  c.translate(-.84*1280*right,-.84*395*right);
  c.scale(zoom,zoom);
  c.drawImage(img[shot],0,0);
  pointer(t);
  c.restore();
  text('Logbat   /   Preview 7',80,855,21,muted,600);
  text('示例日志  ·  操作经剪辑',1360,855,21,muted,500,'right');
  steps.forEach((s,i)=>box(464+i*74,851,60,7,4,i<=idx?teal:'#cde4df'));
}
function render({t=0,still=''}) {
  canvas.width = 1440;
  canvas.height = still==='hero'?390:still==='chart'?610:900;
  const bg = c.createLinearGradient(0,0,1440,canvas.height);
  bg.addColorStop(0,'#eff9f6');
  bg.addColorStop(.48,'#f7fbfb');
  bg.addColorStop(1,'#e5f5f1');
  c.fillStyle = bg;
  c.fillRect(0,0,1440,canvas.height);
  if(still==='hero') intro(1.5,false);
  else if(still==='chart') chart(5);
  else {
    c.save();
    if(t<3 || t>=26.75) {
      c.translate(0,250);
      intro(t<3?t:t-26.75,t>=26.75);
    } else if(t<19.8) demo(t);
    else {
      brand(100,true);
      c.translate(0,163);
      chart(t-19.8);
      text('两款工具均筛出 274,988 行   ·   计至首个匹配稳定表格的采样画面',80,793-163,24,teal,600);
    }
    c.restore();
    for (const cut of [3,19.8,26.75]) {
      c.globalAlpha = 1-ease(Math.abs(t-cut)/.26);
      box(0,0,1440,900,0,'#f5fbf9');
    }
    c.globalAlpha=1;
  }
  return canvas.toDataURL(still?'image/png':'image/jpeg',.97).split(',')[1];
}
