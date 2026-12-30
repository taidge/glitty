document.addEventListener("DOMContentLoaded",()=>{
  const observer=new MutationObserver(()=>{
    if(document.querySelectorAll(".tab").length!==3 || !document.querySelector(".viewport")?.textContent.includes("Finished"))return;
    observer.disconnect();
    setTimeout(()=>window.ipc.postMessage("render-test:preview"),350);
  });
  observer.observe(document.body,{childList:true,subtree:true,characterData:true});
});
