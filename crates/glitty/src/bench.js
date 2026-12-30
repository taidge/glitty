document.addEventListener("DOMContentLoaded",()=>{
  let frames=0,last=-1;
  new MutationObserver(()=>{
    const runs=document.querySelectorAll(".focused .viewport .run");
    const text=Array.from(runs,r=>r.textContent).join("");
    const matches=Array.from(text.matchAll(/frame-(\d{3})/g));
    if(matches.length){
      const n=Number(matches.at(-1)[1]);
      if(n>last){frames++;last=n;}
    }
    if(text.includes("GLITTY_DONE") && last===239 && document.querySelectorAll(".pane").length===4)
      window.ipc.postMessage("render-test:bench visible_steps="+frames+" coalesced="+(240-frames));
  }).observe(document.body,{childList:true,subtree:true,characterData:true});
});
