// Layout and focus assertions for the hidden test fixture, never loaded in production.
document.addEventListener("DOMContentLoaded", () => {
  const verify = () => {
    const view = document.querySelector(".viewport");
    const cell = document.querySelector(".run");
    const grid = document.querySelector(".size")?.textContent;
    const box = view?.getBoundingClientRect();
    const style = cell && getComputedStyle(cell);
    const active = document.querySelector(".active .tabname")?.textContent;
    const other = document.querySelector(".pane.focused .viewport");
    const search = document.querySelector(".findbar:not(.hidden) input");
    const [match,wide] = Array.from(other?.querySelectorAll(".run")||[]).filter(el=>el.textContent==="中");
    const caret = other?.querySelector(".cursor")?.getBoundingClientRect();
    const anchor = document.querySelector(".ime")?.getBoundingClientRect();
    const divider=document.querySelector(".divider.columns")?.getBoundingClientRect();
    const screen=document.querySelector(".inspection[open] textarea[readonly]");
    const bar=document.querySelector(".toolbar");
    const buttons=Array.from(bar?.querySelectorAll("button")||[]).filter(b=>b.offsetWidth);
    const bounds=buttons.map(b=>b.getBoundingClientRect());
    const controlsFit=bar && bar.scrollWidth<=bar.clientWidth+1 &&
      bounds.every((b,i)=>b.width>=15 && b.left>=0 && b.right<=innerWidth+1 &&
        (!i || bounds[i-1].right<=b.left+1));
    const ok = controlsFit && document.querySelector(".position")?.textContent==="Pane 2 / 2" &&
      document.querySelector(".active .pane-count")?.textContent==="2" &&
      screen?.value.includes("中A中") && screen.value.includes("GLITTY_RENDER_OK") &&
      document.querySelector(".commands [role=combobox]") &&
      document.querySelector(".count[role=status]")?.textContent==="2 / 2" &&
      match && getComputedStyle(match).backgroundColor==="rgb(120, 86, 32)" && divider && Math.abs(divider.left+4-box.right-10)<1 &&
      document.querySelector(".palette")?.title.includes("Ctrl+Shift+P") && wide && getComputedStyle(wide).backgroundColor==="rgb(52, 86, 122)" &&
      caret && anchor && Math.abs(caret.x-anchor.x)<1 && Math.abs(caret.y-anchor.y)<1 &&
      Math.abs(wide.getBoundingClientRect().width-2*caret.width)<1 && document.querySelectorAll(".viewport").length===2 &&
      view?.textContent.includes("GLITTY_RENDER_OK") && /^(PowerShell|sh)$/.test(active) &&
      other?.textContent.includes("GLITTY_RENDER_OK") && other.getBoundingClientRect().left > box.right &&
      search?.getBoundingClientRect().width>50 &&
      box.width > 160 && box.height > 100 && box.bottom <= innerHeight &&
      style?.position === "absolute" && parseFloat(style.width) >= 90 &&
      style.whiteSpace === "pre" && grid && parseInt(grid) < 80 && parseInt(grid) > 16;
    return ok;
  };
  function checkMenus(){
    document.querySelector(".inspection").close();
    const popup=document.querySelector(".flyout");
    const key=key=>document.activeElement.dispatchEvent(new KeyboardEvent("keydown",{key,bubbles:true,cancelable:true}));
    const check=(ok,reason)=>{if(!ok)throw new Error(reason);};
    document.querySelector(".more").click();
    const items=[...popup.querySelectorAll("button:enabled")];
    check(!popup.hidden && items.length>=10 && document.activeElement===items[0],"more menu");
    const rect=popup.getBoundingClientRect();
    check(rect.top>=0 && rect.right<=innerWidth+1 && rect.bottom<=innerHeight+1,"menu bounds");
    key("ArrowDown");
    check(document.activeElement===items[1],"menu keyboard navigation");
    items.find(el=>el.querySelector("span").textContent==="Rename tab").click();
    check(document.activeElement===popup.querySelector("input"),"rename input");
    key("Escape");
    check(popup.hidden && document.activeElement===document.querySelector(".findbar input"),"restore search focus");
    document.querySelector(".tab-list").click();
    check(!popup.hidden && document.activeElement===popup.querySelector("[aria-current=true]"),"tab switcher");
    key("Escape");
  }
  let timer;
  const observer = new MutationObserver(() => {
    clearTimeout(timer);
    if(verify()) timer=setTimeout(()=>{
      if(!verify()) return;
      observer.disconnect();
      clearTimeout(deadline);
      try { checkMenus(); }
      catch(e){window.ipc.postMessage("render-test:menu "+e.message);return;}
      window.ipc.postMessage("render-test:ok "+devicePixelRatio);
    },200);
  });
  observer.observe(document.body,{childList:true,subtree:true,attributes:true});
  const deadline=setTimeout(()=>{
    if(!verify()) window.ipc.postMessage("render-test:"+document.body.innerHTML.slice(0,3500));
  },6500);
});


// The host has detached the second pane. Exercise pointer cancellation,
// reordering a background tab and the keyed Glory update on two live PTYs.
window.testTabDrag=()=>{
  const entries=()=>Array.from(document.querySelectorAll(".tabs .tab"));
  let attempts=0;
  function waitFor(condition,next){
    if(condition()) next();
    else if(++attempts<180) setTimeout(()=>waitFor(condition,next),25);
    else window.ipc.postMessage("render-test:tab drag timed out: "+entries().map(t=>t.className));
  }
  waitFor(()=>entries().length===2 && entries()[1].matches(".active"),()=>{
    const [first,last]=entries();
    const button=first.querySelector(".tabname");
    const title=button.textContent;
    const start=first.getBoundingClientRect(), end=last.getBoundingClientRect();
    // With a single visible slot, wait for automatic scrolling at the edge.
    const x=(last.hidden?start:end).right-3;
    const pointer=(type,x)=>button.dispatchEvent(new PointerEvent(type,{button:0,buttons:type==="pointerup"?0:1,pointerId:4,bubbles:true,clientX:x,clientY:21}));
    function begin(){
      pointer("pointerdown",start.left+25);
      pointer("pointermove",x);
    }
    if(first.hidden){
      // The active tab is on the right. Drag it to the left across the overflow.
      const r=last.getBoundingClientRect(), hit=last.querySelector(".tabname");
      const move=(type,x)=>hit.dispatchEvent(new PointerEvent(type,{button:0,buttons:1,pointerId:9,bubbles:true,clientX:x,clientY:21}));
      move("pointerdown",r.right-48);
      move("pointermove",r.left+3);
      waitFor(()=>!first.hidden,()=>move("pointerup",r.left+3));
    } else {
      begin();
      if(!document.querySelector(".moving-tab"))return window.ipc.postMessage("render-test:no drag feedback");
      pointer("pointercancel",x);
      if(document.querySelector(".moving-tab"))return window.ipc.postMessage("render-test:cancel drag");
      begin();
      pointer("pointerup",x);
    }
    waitFor(()=>entries()[0]===last && last.matches(".active") && button.textContent===title,()=>window.ipc.postMessage("render-test:drag"));
  });
};

window.testTheme=preview=>{
  const root=document.documentElement;
  const theme=preview?"dusk":"dark";
  const alpha=preview?76:100;
  let attempts=0;
  function check(){
    if(root.dataset.theme===theme && parseFloat(root.style.getPropertyValue("--opacity"))===alpha){
      window.ipc.postMessage(preview?"render-test:cancel":"render-test:reopen");
    } else if(++attempts<65) setTimeout(check,25);
    else window.ipc.postMessage("render-test:preview or rollback failed");
  }
  check();
};
