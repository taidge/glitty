document.addEventListener("DOMContentLoaded",()=>setTimeout(()=>{
  const $=id=>document.getElementById(id);
  try{
    if(document.querySelectorAll("#themes input").length!==5 || !$("save").offsetWidth || document.body.scrollWidth>innerWidth+1)
      throw new Error("Settings layout "+[innerWidth,innerHeight,document.body.scrollWidth,$("save").offsetWidth]);
    window.ipc.postMessage("test:ready");
    document.querySelector('[value="dusk"]').click();
    $("opacity").value="76";
    $("opacity").dispatchEvent(new Event("input",{bubbles:true}));
    $("native_titlebar").checked=true;
    const native=window.preferences.active==="wry";
    $("renderer").value=native?"native":"wry";
    $("renderer").dispatchEvent(new Event("input",{bubbles:true}));
    if($("opacity").disabled!==native||!$("renderer-note").textContent.includes("restart"))throw new Error("Renderer switch");
    if($("gpu-row").hidden===native || $("native_gpu").checked)throw new Error("GPU preference visibility");
    if(native)$("native_gpu").click();
    if($("percentage").value!=="76%" || document.documentElement.dataset.theme!=="dusk")
      throw new Error("Settings preview");
    document.querySelector('[data-page="text"]').click();
    if(!document.querySelector("#text .preview").offsetWidth)throw new Error("Font preview");
    document.querySelector('[data-page="colors"]').click();
    const red=document.querySelector('input[aria-label="Normal Red hex"]');
    red.value="#fbb123";
    red.dispatchEvent(new Event("input",{bubbles:true}));
    if(document.querySelector('input[aria-label="Normal Red"]').value!==red.value)
      throw new Error("ANSI color editing");
    window.ipc.postMessage("test:prepared");
  }catch(e){window.ipc.postMessage("test:"+e.message);}
},320));