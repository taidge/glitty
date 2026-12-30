// Toolbar controls are Glory widgets. The WebView owns transient menus,
// keyboard focus and the Windows resize handles at the edge of the client area.
globalThis.glittyChrome = ({root, send, execute, focus, warning}) => {
  const bar=root.querySelector(".toolbar");
  const tabs=bar.querySelector(".tabs");
  const frame=document.documentElement.dataset.frame==="true";
  const windowCommand=name=>window.ipc.postMessage("frame:"+name);
  const idOf=tab=>Number(tab.className.match(/\btab-(\d+)\b/)[1]);
  const nameOf=tab=>tab.querySelector(".tabname").textContent;
  const icons={
    plus:"M10 3.5v13M3.5 10h13",
    down:"M5 8l5 5 5-5", up:"M5 12l5-5 5 5",
    close:"M5 5l10 10M15 5 5 15",
    columns:"M4 3h12q2 0 2 2v10q0 2-2 2H4q-2 0-2-2V5q0-2 2-2ZM10 3v14",
    rows:"M4 3h12q2 0 2 2v10q0 2-2 2H4q-2 0-2-2V5q0-2 2-2ZM2 10h16",
    search:"M14.2 8.6a5.7 5.7 0 1 1-11.4 0 5.7 5.7 0 1 1 11.4 0ZM12.6 12.6l4.5 4.5",
    more:"M4 10h.1M10 10h.1M16 10h.1",
    minimize:"M4 10h12",maximize:"M4 4h12v12H4Z",restore:"M7 6V3h10v10h-3M3 7h10v10H3Z",
    shell:"M3.5 4.5 9 10l-5.5 5.5M10 15.5h6.5",
    info:"M18 10a8 8 0 1 0-16 0 8 8 0 1 0 16 0ZM10 9v5M10 6h.1",
    folder:"M2 5q0-1 1-1h5l2 2h7q1 0 1 1v8q0 1-1 1H3q-1 0-1-1ZM2 8h16",
    lock:"M5 9h10v8H5ZM7 9V6a3 3 0 0 1 6 0v3",
    zoom:"M3 8V3h5M12 3h5v5M17 12v5h-5M8 17H3v-5",
    check:"M3.5 10 8 14.5 16.5 6",
    pane:"M3 4h14v12H3ZM10 4v12M10 10h7",
    copy:"M7 7h10v10H7ZM4 13H3V3h10v1",
    paste:"M7 4H4v13h12V4h-3M7 2h6v4H7ZM7 10h6M7 13h4",
    rename:"M3 17l1-4L14 3l3 3L7 16ZM12 5l3 3",
    swap:"M2 6h15l-3-3M18 14H3l3 3",
    detach:"M10 4H4v12h12v-6M10 10l7-7M12 3h5v5",
    save:"M3 3h11l3 3v11H3ZM6 3v5h7V3M6 17v-6h8v6",
    settings:"M7 3h6l1 2 3 1v3l-1 1 1 2v3l-3 1-1 2H7l-1-2-3-1v-3l1-2-1-2V6l3-1ZM13 10a3 3 0 1 1-6 0 3 3 0 1 1 6 0",
    theme:"M18 10a8 8 0 1 0-16 0 8 8 0 1 0 16 0ZM10 2v16M12 3v14M14 4v12M16 6v8",
    commands:"M2 4h16v12H2ZM5 8l2 2-2 2M10 12h4",
    exit:"M3 3h14v14H3ZM7 7l6 6M7 13l6-6",
  };
  for(const [id,path] of Object.entries(icons)){
    const stroke=id==="more"?3:id==="shell"?2:["minimize","maximize","restore"].includes(id)?1.3:1.55;
    const svg='<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 20 20"><path d="'+path+'" fill="none" stroke="black" stroke-width="'+stroke+'" stroke-linecap="round" stroke-linejoin="round"/></svg>';
    root.ownerDocument.documentElement.style.setProperty("--i-"+id,'url("data:image/svg+xml,'+encodeURIComponent(svg)+'")');
  }
  const popup=document.createElement("div");
  popup.className="flyout";
  popup.hidden=true;
  document.body.appendChild(popup);
  let anchor=null;
  function hide(restore=true){
    if(popup.hidden)return;
    popup.hidden=true;
    popup.replaceChildren();
    anchor?.setAttribute("aria-expanded","false");
    anchor=null;
    if(restore)focus();
  }
  function begin(trigger,label,role="menu"){
    if(warning())return false;
    const toggle=anchor===trigger && !popup.hidden;
    hide(false);
    if(toggle){focus();return false;}
    anchor=trigger;
    anchor.setAttribute("aria-expanded","true");
    popup.setAttribute("role",role);
    popup.setAttribute("aria-label",label);
    popup.hidden=false;
    return true;
  }
  function place(x,y){
    const r=anchor.getBoundingClientRect();
    const left=x??(anchor.matches(".more")?r.right-popup.offsetWidth:r.left);
    popup.style.left=Math.max(6,Math.min(innerWidth-popup.offsetWidth-6,left))+"px";
    popup.style.top=Math.max(6,Math.min(innerHeight-popup.offsetHeight-6,y??r.bottom+5))+"px";
    (popup.querySelector('[aria-current=true],input')||popup.querySelector("button:not(:disabled)"))?.focus({preventScroll:true});
    popup.querySelector("[aria-current=true]")?.scrollIntoView({block:"nearest"});
  }
  function item(label,icon,run,hint="",disabled=false){
    const button=document.createElement("button"), text=document.createElement("span");
    button.type="button";
    button.setAttribute("role","menuitem");
    button.style.setProperty("--icon","var(--i-"+icon+")");
    text.textContent=label;
    button.appendChild(text);
    button.disabled=disabled;
    if(hint){
      const key=document.createElement("kbd");
      key.textContent=hint;
      button.appendChild(key);
    }
    button.onclick=()=>{hide();run();};
    popup.appendChild(button);
    return button;
  }
  const separator=()=>popup.appendChild(document.createElement("hr"));
  function command(id,icon,disabled=false){
    const [,label,key,action]=window.glittyFont.commands.find(c=>c[0]===id);
    item(label,icon,()=>execute(action),key,disabled);
  }
  function rename(tab){
    const id=idOf(tab);
    if(!begin(tab,"Rename tab","dialog"))return;
    const label=document.createElement("label"), input=document.createElement("input");
    label.textContent="Rename tab";
    input.placeholder="Leave blank for automatic title";
    input.value=nameOf(tab);
    input.maxLength=64;
    label.appendChild(input);
    popup.appendChild(label);
    place();
    input.select();
    input.onkeydown=e=>{
      if(e.key==="Enter" && !e.isComposing && e.keyCode!==229){
        e.preventDefault();
        send({rename:[id,input.value]});
        hide();
      }
    };
  }
  function actions(trigger){
    if(!begin(trigger,"Terminal actions"))return;
    const tab=tabs.querySelector(".active");
    const single=!tab?.querySelector(".pane-count")?.textContent;
    command("palette","commands");
    command("settings","settings");
    command("find","search");
    separator();
    command("copy","copy");
    command("paste","paste",!tab||tab.matches(".locked,.exited"));
    separator();
    command("split-right","columns");
    command("split-down","rows");
    command("zoom","zoom",single);
    command("balance","pane",single);
    command("swap","swap",single);
    command("detach","detach",single);
    separator();
    if(tab)command("rename-tab","rename");
    command("readonly","lock");
    command("toggle-theme","theme");
    command("save-layout","save");
    place();
  }
  function switcher(trigger){
    if(!begin(trigger,"Open tabs"))return;
    for(const tab of tabs.querySelectorAll(".tab")){
      const btn=item(nameOf(tab),tab.matches(".active")?"check":"shell",()=>send({switch:idOf(tab)}));
      if(tab.matches(".active"))btn.setAttribute("aria-current","true");
    }
    separator();
    command("new","plus");
    place();
  }
  for(const [id,label] of Object.entries({"tab-list":"List tabs",more:"More actions",minimize:"Minimize",maximize:"Maximize",quit:"Close window"})){
    const el=bar.querySelector("."+id);
    el.title=label;
    el.setAttribute("aria-label",label);
    if(id==="tab-list" || id==="more"){
      el.setAttribute("aria-haspopup","menu");
      el.setAttribute("aria-expanded","false");
    }
  }
  tabs.setAttribute("role","group");
  tabs.setAttribute("aria-label","Terminal tabs");
  let drag=null;
  function fitTabs(){
    const entries=[...tabs.querySelectorAll(".tab")];
    const style=getComputedStyle(bar);
    const px=n=>parseFloat(n)||0;
    let available=bar.clientWidth-px(style.paddingLeft)-px(style.paddingRight);
    for(const el of bar.children){
      if(el===tabs)continue;
      const css=getComputedStyle(el);
      if(css.display==="none")continue;
      available-=(el.matches(".drag-space")?px(css.flexBasis):el.offsetWidth)+px(css.marginLeft)+px(css.marginRight);
    }
    const active=entries.findIndex(t=>t.matches(".active"));
    const range=glittyControls.tabRange(entries.length,active,available);
    const slots=range.end-range.start, width=range.width;
    const start=drag?.moving?Math.min(drag.start,entries.length-slots):range.start;
    const end=start+slots;
    tabs.style.setProperty("--tab-width",width+"px");
    entries.forEach((tab,i)=>tab.toggleAttribute("hidden",i<start||i>=end));
    const trigger=bar.querySelector(".tab-list");
    trigger.title="List tabs ("+entries.length+")";
    trigger.toggleAttribute("data-overflow",entries.length>end-start);
  }
  new ResizeObserver(fitTabs).observe(bar);
  function syncTabs(){
    fitTabs();
    for(const tab of tabs.querySelectorAll(".tab")){
      const button=tab.querySelector(".tabname");
      button.setAttribute("aria-pressed",String(tab.matches(".active")));
      const suffix=tab.matches(".exited")?" · Exited":tab.matches(".locked")?" · Read only":"";
      button.title=nameOf(tab)+suffix+" · Double-click to rename";
      const close=tab.querySelector(".close");
      close.title="Close "+nameOf(tab);
      close.setAttribute("aria-label",close.title);
    }
  }
  new MutationObserver(syncTabs).observe(tabs,{subtree:true,attributes:true,attributeFilter:["class"],characterData:true,childList:true});
  syncTabs();
  function updateDrop(){
    const visible=[...tabs.querySelectorAll(".tab:not([hidden])")];
    const rects=visible.map(el=>{
      const {left,right}=el.getBoundingClientRect();
      return {left,right,id:idOf(el)};
    });
    const bounds=tabs.getBoundingClientRect();
    const valid=drag.y>=0 && drag.y<=bounds.bottom+18 && drag.x>=bounds.left-26 && drag.x<bounds.right+26;
    drag.target=valid?glittyControls.tabDrop(rects,drag.x):null;
    drag.line.hidden=!drag.target;
    if(drag.target)drag.line.style.left=Math.round(drag.target.line-1)+"px";
    drag.ghost.style.left=Math.max(0,Math.min(innerWidth-drag.ghost.offsetWidth,drag.x-drag.offset))+"px";
    const direction=drag.x<bounds.left+18?-1:drag.x>bounds.right-18?1:0;
    const next=drag.start+direction;
    clearTimeout(drag.timer);
    if(valid && direction && next>=0 && next<=tabs.childElementCount-visible.length){
      drag.timer=setTimeout(()=>{
        drag.start=next;
        fitTabs();
        updateDrop();
      },320);
    }
  }
  function finishDrag(commit=false){
    const old=drag;
    if(!old)return;
    drag=null;
    if(!old.moving)return;
    clearTimeout(old.timer);
    old.ghost.remove();
    old.line.remove();
    old.tab.removeAttribute("data-dragging");
    if(tabs.hasPointerCapture(old.pointer))tabs.releasePointerCapture(old.pointer);
    fitTabs();
    if(commit && old.target && old.id!==old.target.id)
      send({reorder:[old.id,old.target.id,old.target.after]});
    focus();
  }
  tabs.addEventListener("pointerdown",e=>{
    const tab=e.target.closest(".tabname")?.closest(".tab");
    if(!tab || drag || e.button!==0 || tabs.childElementCount<2 || warning())return;
    drag={tab,id:idOf(tab),pointer:e.pointerId,origin:e.clientX,offset:e.clientX-tab.getBoundingClientRect().left};
  });
  window.addEventListener("pointermove",e=>{
    if(!drag || drag.pointer!==e.pointerId)return;
    if(!(e.buttons&1) || !drag.tab.isConnected){finishDrag();return;}
    if(!drag.moving){
      if(Math.abs(e.clientX-drag.origin)<6)return;
      drag.moving=true;
      drag.start=[...tabs.children].findIndex(el=>!el.hidden);
      if(e.isTrusted)tabs.setPointerCapture(e.pointerId);
      drag.tab.setAttribute("data-dragging","");
      drag.ghost=document.createElement("div");
      drag.ghost.className="moving-tab";
      drag.ghost.textContent=nameOf(drag.tab);
      drag.ghost.style.width=drag.tab.offsetWidth+"px";
      drag.line=document.createElement("div");
      drag.line.className="drop-line";
      document.body.append(drag.ghost,drag.line);
    }
    drag.x=e.clientX; drag.y=e.clientY;
    updateDrop();
  },true);
  window.addEventListener("pointerup",e=>{
    if(drag?.pointer!==e.pointerId)return;
    if(drag.moving){
      drag.x=e.clientX;drag.y=e.clientY;
      updateDrop();
      e.preventDefault();
    }
    finishDrag(true);
  },true);
  for(const type of ["blur","resize","pointercancel","lostpointercapture"])
    window.addEventListener(type,()=>finishDrag());
  let lastWheel=-Infinity;
  tabs.addEventListener("wheel",e=>{
    if(drag || tabs.childElementCount<2)return;
    e.preventDefault();
    const delta=e.deltaX||e.deltaY;
    if(!delta || e.timeStamp-lastWheel<125)return;
    lastWheel=e.timeStamp;
    send(delta>0?"next":"prev");
  },{passive:false});
  tabs.addEventListener("auxclick",e=>{
    const tab=e.target.closest(".tab");
    if(tab && e.button===1)send({close:idOf(tab)});
  });
  tabs.addEventListener("dblclick",e=>{
    if(e.target.closest(".tabname"))rename(e.target.closest(".tab"));
  });
  tabs.addEventListener("contextmenu",e=>{
    const tab=e.target.closest(".tab");
    if(!tab||!begin(tab,"Tab actions"))return;
    item("Rename tab","rename",()=>rename(tab));
    item("New tab","plus",()=>send("new"));
    separator();
    item("Close tab","close",()=>send({close:idOf(tab)}));
    place(e.clientX,e.clientY);
  });
  bar.addEventListener("click",e=>{
    const button=e.target.closest("button");
    if(!button)return;
    if(button.matches(".tab-list"))switcher(button);
    if(button.matches(".more"))actions(button);
    if(frame && button.matches(".minimize,.maximize"))windowCommand(button.matches(".minimize")?"minimize":"maximize");
  });
  document.addEventListener("pointerdown",e=>{
    if(!popup.contains(e.target) && !anchor?.contains(e.target))hide();
  },true);
  window.addEventListener("blur",()=>hide(false));
  window.addEventListener("resize",()=>hide());
  window.glittyMaximized=maximized=>{
    document.documentElement.classList.toggle("maximized",maximized);
    const b=bar.querySelector(".maximize");
    b.title=maximized?"Restore":"Maximize";
    b.setAttribute("aria-label",b.title);
  };
  if(frame){
    for(const edge of ["n","s","e","w","nw","ne","sw","se"]){
      const handle=document.createElement("div");
      handle.className="edge "+edge;
      handle.style.cursor=edge+"-resize";
      handle.setAttribute("aria-hidden","true");
      handle.onmousedown=e=>{if(e.button===0){e.preventDefault();windowCommand(edge);}};
      document.body.appendChild(handle);
    }
  }
  return {
    get open(){return !popup.hidden;},
    renameActive(){const tab=tabs.querySelector(".active");if(tab)rename(tab);},
    hide,
    keydown(e){
      if(drag?.moving && e.key==="Escape"){e.preventDefault();finishDrag();return true;}
      if(popup.hidden)return false;
      if(e.isComposing||e.keyCode===229)return true;
      if(e.key==="Escape"){e.preventDefault();hide();return true;}
      if(popup.querySelector("input")){if(e.key==="Tab")e.preventDefault();return true;}
      const items=[...popup.querySelectorAll("button:not(:disabled)")];
      const index=items.indexOf(document.activeElement);
      if(["Tab","ArrowDown","ArrowUp","Home","End"].includes(e.key)){
        e.preventDefault();
        const step=e.key==="ArrowUp" || (e.key==="Tab"&&e.shiftKey)?-1:1;
        items[e.key==="Home"?0:e.key==="End"?items.length-1:(index+step+items.length)%items.length]?.focus();
      }else if(e.key!=="Enter"&&e.key!==" ")e.preventDefault();
      return true;
    }
  };
};
