document.addEventListener("DOMContentLoaded",()=>{
  const {config,defaults,path,windows}=window.preferences;
  const $=id=>document.getElementById(id);
  const form=$("preferences"), root=document.documentElement;
  const send=value=>window.ipc.postMessage(value);
  const system=matchMedia("(prefers-color-scheme: light)");
  const colors={
    dark:["Midnight","#10131b","#72edc2","#90acfc"],
    light:["Daylight","#fafbfd","#087966","#5373b2"],
    dusk:["Dusk","#1b1929","#c4afff","#dc99cd"],
    forest:["Forest","#101d1b","#b1df86","#70d3bf"],
    system:["System","linear-gradient(115deg,#10131b 50%,#fafbfd 50%)","#31b396","#668dce"]
  };
  for(const [id,[name,tile,ink,code]] of Object.entries(colors)){
    const label=document.createElement("label");
    label.style.cssText="--tile:"+tile+";--ink:"+ink+";--code:"+code;
    label.innerHTML='<input name="theme" type="radio"><div><i></i><i></i><i></i></div><span></span>';
    label.querySelector("input").value=id;
    label.querySelector("span").textContent=name;
    $("themes").appendChild(label);
  }
  const page=id=>{
    for(const el of document.querySelectorAll("section"))el.hidden=el.id!==id;
    for(const b of document.querySelectorAll("[data-page]"))b.setAttribute("aria-current",String(b.dataset.page===id));
    document.querySelector("main").scrollTop=0;
  };
  for(const b of document.querySelectorAll("[data-page]"))b.onclick=()=>page(b.dataset.page);
  const palettes=Object.fromEntries(window.preferences.palettes);
  for(const id of Object.keys(palettes))$("scheme").add(new Option(colors[id][0],id));
  let ansi={};
  function drawColors(){
    const theme=$("scheme").value;
    const palette=ansi[theme]||palettes[theme];
    $("swatches").replaceChildren();
    ["Black","Red","Green","Yellow","Blue","Magenta","Cyan","White"].forEach((name,index)=>{
      const row=document.createElement("div");
      const title=document.createElement("span");
      title.textContent=name;
      row.append(title);
      for(const slot of [index,index+8]){
        const label=(slot<8?"Normal ":"Bright ")+name;
        const pair=document.createElement("div");
        const picker=document.createElement("input"),hex=document.createElement("input");
        picker.type="color"; hex.type="text"; hex.maxLength=7;
        picker.setAttribute("aria-label",label);
        hex.setAttribute("aria-label",label+" hex");
        hex.spellcheck=false;
        picker.value=hex.value=palette[slot];
        function change(value){
          (ansi[theme]??=palettes[theme].slice())[slot]=value;
          preview();
        }
        picker.oninput=()=>{hex.value=picker.value;change(picker.value);};
        hex.oninput=()=>{
          if(/^#[a-f\d]{6}$/i.test(hex.value)){picker.value=hex.value;change(picker.value);}
        };
        hex.onblur=()=>{hex.value=picker.value;};
        pair.append(picker,hex);
        row.append(pair);
      }
      $("swatches").append(row);
    });
  }
  $("scheme").onchange=drawColors;
  $("reset-colors").onclick=()=>{delete ansi[$("scheme").value];drawColors();preview();};
  const fields=["renderer","native_gpu","font_family","font_size","line_height","cursor","scrollback","image_preview","native_titlebar"];
  $("path").value=path||"Unavailable";
  $("titlebar").hidden=!windows;
  $("choose").hidden=!windows;
  $("choose").onclick=()=>send("font:"+$("font_family").value);
  window.useFont=family=>{$("font_family").value=family;show();};
  const selected=()=>form.elements.namedItem("theme").value;
  let opacity;
  function show(){
    const native=$("renderer").value==="native";
    const active=window.preferences.active;
    $("gpu-row").hidden=!native;
    $("gpu-note").textContent=active==="native"?"Active · "+window.preferences.adapter:"Terminal GPU pipeline with automatic CPU fallback";
    const restart=active!==$("renderer").value || (native && config.native_gpu!==$("native_gpu").checked);
    $("renderer-note").textContent="Running "+(active==="native"?"Native":"Wry")+" · "+
      (restart?"Save and restart to switch.":"Changes apply on next launch.")+
      (native?" System title bar, opaque background.":"");
    $("opacity").disabled=native;
    $("native_titlebar").disabled=native;
    $("image_preview").disabled=native;
    $("png-note").textContent=native?"Inline image preview requires Wry.":"Only enable for trusted sessions.";
    $("opacity-note").textContent=native?"Background opacity is available with Wry.":"Only the terminal background changes. Text stays opaque.";
    root.dataset.theme=selected()==="system"?(system.matches?"light":"dark"):selected();
    root.dataset.cursor=$("cursor").value;
    $("percentage").value=Math.round(opacity*100)+"%";
    root.style.setProperty("--font",JSON.stringify($("font_family").value)+', Consolas, monospace');
    const sample=document.querySelector("#text .preview");
    sample.style.fontSize=Math.max(10,Math.min(32,$("font_size").valueAsNumber||16))+"px";
    sample.style.lineHeight=Math.max(1,Math.min(2,$("line_height").valueAsNumber||1.4));
  }
  function load(cfg) {
    for(const id of fields){
      const el=$(id);
      if(el.type==="checkbox")el.checked=cfg[id];else el.value=cfg[id];
    }
    form.elements.namedItem("theme").value=cfg.theme;
    opacity=cfg.background_opacity;
    $("opacity").value=Math.round(100*opacity);
    ansi=JSON.parse(JSON.stringify(cfg.ansi||{}));
    show();
    $("scheme").value=root.dataset.theme;
    drawColors();
  }
  window.showError=message=>{
    document.querySelector("[role=alert]").textContent=message;
    $("save").disabled=false;
  };
  const preview=()=>send("preview:"+JSON.stringify([selected(),opacity,ansi]));
  system.addEventListener("change",show);
  form.oninput=e=>{
    if(e.target.id==="opacity")opacity=e.target.valueAsNumber/100;
    show();
    if(e.target.name==="theme"){
      $("scheme").value=root.dataset.theme;
      drawColors();
    }
    if(e.target.name==="theme"||e.target.id==="opacity")preview();
  };
  form.addEventListener("invalid",e=>page(e.target.closest("section").id),true);
  $("reset").onclick=()=>{load(defaults);preview();};
  $("cancel").onclick=()=>send("cancel");
  form.onsubmit=e=>{
    e.preventDefault();
    const next={...config,ansi,theme:selected(),background_opacity:opacity};
    for(const id of fields){
      const el=$(id);
      next[id]=el.type==="checkbox"?el.checked:el.type==="number"?el.valueAsNumber:el.value.trim();
    }
    if(!next.font_family){page("text");$("font_family").focus();window.showError("Enter a font family.");return;}
    $("save").disabled=true;
    send("save:"+JSON.stringify(next));
  };
  document.addEventListener("keydown",e=>{
    if(e.key==="Escape"){e.preventDefault();send("cancel");}
    if((e.metaKey||e.ctrlKey)&&e.code==="KeyS"){e.preventDefault();form.requestSubmit();}
  });
  page("appearance");
  load(config);
});
