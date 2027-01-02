// Glory owns the views. The host measures the grid and normalizes browser events.
(() => {
  const send = action => window.ipc.postMessage("glitty:" + JSON.stringify(action));
  document.addEventListener("DOMContentLoaded", () => {
    const root = document.getElementById("glory-root");
    const editor = document.createElement("textarea");
    editor.className = "ime";
    editor.autocapitalize = "off";
    editor.spellcheck = false;
    editor.setAttribute("aria-label", "Terminal input");
    document.body.appendChild(editor);

    let chrome;
    const query = () => root.querySelector(".findbar:not(.hidden) input");
    const warning = () => root.querySelector(".warning:not(.hidden)");
    const menu=document.createElement("dialog");
    menu.className="commands";
    menu.setAttribute("aria-label","Command palette");
    const filter=document.createElement("input"), list=document.createElement("div");
    filter.placeholder="Search commands";
    filter.setAttribute("aria-label",filter.placeholder);
    filter.spellcheck=false;
    filter.setAttribute("role","combobox");
    filter.setAttribute("aria-controls","command-list");
    filter.setAttribute("aria-expanded","true");
    filter.setAttribute("aria-autocomplete","list");
    list.id="command-list";
    list.setAttribute("role","listbox");
    list.setAttribute("aria-label","Commands");
    menu.append(filter,list);
    document.body.appendChild(menu);
    const inspection=document.createElement("dialog");
    inspection.className="inspection";
    document.body.appendChild(inspection);
    inspection.onclose=()=>{inspection.replaceChildren();focus();};
    window.glittyInspect=(image,value)=>{
      if(warning())return;
      menu.close();
      const title=document.createElement("h2"), close=document.createElement("button");
      title.textContent=image?"Image preview":"Visible terminal text";
      inspection.setAttribute("aria-label",title.textContent);
      close.textContent="Close · Esc";
      close.onclick=()=>inspection.close();
      const body=document.createElement(image?"img":"textarea");
      if(image) {
        body.alt="Inline PNG from the focused terminal";
        body.src="data:image/png;base64,"+value;
      } else {
        body.readOnly=true;
        body.wrap="off";
        body.spellcheck=false;
        body.setAttribute("aria-label","Terminal screen snapshot");
        body.value=value;
      }
      inspection.replaceChildren(title,close,body);
      inspection.showModal();
      (image?close:body).focus();
    };
    const bindings=new Map();
    let matches=[], index=0;
    function updateBindings() {
      bindings.clear();
      for (const [id,label,key,action] of window.glittyFont.commands) {
        if(key) bindings.set(key,action);
        const control=root.querySelector("."+id);
        if(control) control.title=key ? label+" · "+key : label;
      }
    }
    function highlight(next) {
      if(!matches.length) return;
      list.children[index]?.classList.remove("chosen");
      list.children[index]?.setAttribute("aria-selected","false");
      index=(next+matches.length)%matches.length;
      list.children[index].classList.add("chosen");
      list.children[index].setAttribute("aria-selected","true");
      filter.setAttribute("aria-activedescendant",list.children[index].id);
      list.children[index].scrollIntoView({block:"nearest"});
    }
    function populate() {
      matches=glittyControls.filter(window.glittyFont.commands,filter.value);
      list.replaceChildren();
      filter.removeAttribute("aria-activedescendant");
      if(!matches.length) list.textContent="No matching commands";
      for(const [id,label,key,action] of matches) {
        const item=document.createElement("button"), shortcut=document.createElement("kbd");
        item.id="cmd-"+id;
        item.setAttribute("role","option");
        item.tabIndex=-1;
        item.textContent=label;
        shortcut.textContent=key;
        item.appendChild(shortcut);
        item.onclick=()=>execute(action);
        list.appendChild(item);
      }
      highlight(0);
    }
    function execute(action) {
      if(action==="palette"){
        if(warning())return;
        filter.value="";
        menu.showModal();
        populate();
        filter.focus();
      } else if(action==="rename-tab"){
        menu.close();
        chrome.renameActive();
      } else {
        menu.close();
        focus();
        send(action);
      }
    }
    filter.oninput=populate;
    menu.onclose=()=>focus();
    menu.onclick=e=>{if(e.target===menu)menu.close();};
    const focus = () => !inspection.open && !chrome?.open && (warning()?.querySelector(".cancel") || (menu.open && filter) || query() || editor).focus({preventScroll:true});
    let surface, width, height, size = window.glittyFont.size;
    const ime=glittyControls.composition(text=>send({text}));
    let finding = false, confirming = false, active;
    let sensitive = false, regex = false, previous = null;
    function clearResults() {
      if(previous!==null) send("clearfind");
      previous=null;
    }
    function search(backward) {
      const field = query();
      if (!field?.value) return;
      const pane = root.querySelector(".pane.focused")?.className;
      const key = JSON.stringify([field.value,sensitive,regex,pane]);
      send({search:{text:field.value,backward,regex,sensitive,repeat:key===previous}});
      previous = key;
    }
    function measure() {
      if (!surface) return;
      height = Math.round(size * window.glittyFont.height);
      document.documentElement.style.setProperty("--mono",
        JSON.stringify(window.glittyFont.family)+', Consolas, "SFMono-Regular", "DejaVu Sans Mono", monospace');
      document.documentElement.style.setProperty("--font", size + "px");
      document.documentElement.style.setProperty("--line", height + "px");
      const sample = document.createElement("span");
      sample.className = "measure";
      sample.textContent = "0".repeat(100);
      document.body.appendChild(sample);
      width = sample.getBoundingClientRect().width / 100;
      sample.remove();
      if (width && surface.clientWidth && surface.clientHeight)
        send({resize:[surface.clientWidth,surface.clientHeight,width,height]});
    }
    function observe() {
      if (!surface) {
        surface = root.querySelector(".surface");
        if (!surface) return;
        chrome=glittyChrome({root,send,execute,focus,warning});
        new ResizeObserver(measure).observe(surface);
        measure();
        focus();
        updateBindings();
        root.querySelector(".count")?.setAttribute("role","status");
        root.querySelector(".status")?.setAttribute("role","status");
        const alert=root.querySelector(".warning");
        alert?.setAttribute("role","alertdialog");
        alert?.setAttribute("aria-modal","true");
        alert?.setAttribute("aria-label","Confirmation required");
        const preview=root.querySelector(".preview");
        if(preview) { preview.id="confirmation-text"; alert?.setAttribute("aria-describedby",preview.id); }
        const hints = {close:"Close tab and all its panes",regex:"Regular expression",
          sensitive:"Match case",older:"Previous · Enter",newer:"Next · Shift+Enter","end-find":"Close · Esc"};
        for (const [name,hint] of Object.entries(hints))
          root.querySelectorAll("."+name).forEach(el => el.title=hint);
        const field = root.querySelector(".findbar input");
        if (field) { field.placeholder="Search history"; field.spellcheck=false; field.maxLength=1024; field.oninput=clearResults; }
      }
      const cursor = surface.querySelector(".focused .cursor");
      if (cursor) {
        const rect = cursor.getBoundingClientRect();
        editor.style.left = Math.max(0,Math.min(rect.left,innerWidth - (ime.composing ? 12*size : 1))) + "px";
        editor.style.top = rect.top + "px";
      }
      const tab = root.querySelector(".tab.active");
      if (tab && active!==tab) {
        active=tab;
        active.scrollIntoView({block:"nearest",inline:"nearest"});
      }
      if(warning() && chrome?.open) chrome.hide();
      if(warning() && menu.open) menu.close();
      if(warning() && inspection.open) inspection.close();
      if (finding!==!!query() || confirming!==!!warning()) {
        finding=!!query(); confirming=!!warning();
        previous=null;
        focus();
        if (finding && !confirming) query().select();
      }
    }
    window.addEventListener("glitty-font",()=>{size=window.glittyFont.size;updateBindings();measure();});
    new MutationObserver(observe).observe(root, {childList:true,subtree:true,attributes:true,attributeFilter:["class","style"]});
    observe();

    editor.addEventListener("compositionstart", () => {
      ime.start();
      editor.classList.add("composing");
      observe();
    });
    editor.addEventListener("compositionend", e => {
      ime.end(e.data);
      editor.classList.remove("composing");
      editor.value = "";
      observe();
    });
    editor.addEventListener("input", e => {
      ime.input(editor.value,e.isComposing);
      if (!ime.composing && !e.isComposing) editor.value = "";
    });
    const held=new Map();
    function sendKey(e,key) {
      const pane=surface?.querySelector(".focused");
      held.set(e.code,{key,pane});
      send({key:[key,e.ctrlKey,e.altKey,e.shiftKey,e.repeat?2:1]});
    }
    document.addEventListener("keyup",e=>{
      const entry=held.get(e.code);
      held.delete(e.code);
      if(!chrome?.open && !inspection.open && entry && entry.pane?.matches(".focused") && entry.pane.isConnected && !warning() && !menu.open && !query())
        send({key:[entry.key,e.ctrlKey,e.altKey,e.shiftKey,3]});
    },true);
    window.addEventListener("blur",()=>held.clear());
    document.addEventListener("keydown", e => {
      if(chrome?.keydown(e))return;
      if(inspection.open){
        if(e.key==="Escape"){e.preventDefault();inspection.close();}
        return;
      }
      ime.key();
      if (ime.composing || e.isComposing || e.keyCode===229 || e.key==="Dead" || e.getModifierState("AltGraph")) return;
      const {key,ctrlKey:ctrl,altKey:alt,shiftKey:shift} = e;
      const action=!e.metaKey && bindings.get(glittyControls.chord(e));
      const all=surface?.querySelector(".focused.report-keys");
      if (["Control","Alt","Shift","Meta","CapsLock","NumLock"].includes(key)) {
        if(all && !warning() && !menu.open && !query()) sendKey(e,e.code);
        return;
      }
      if(menu.open) {
        if(key==="Escape") menu.close();
        else if(key==="ArrowUp" || key==="ArrowDown") highlight(index+(key==="ArrowUp"?-1:1));
        else if(key==="Enter") { if(matches.length && !e.repeat) execute(matches[index][3]); }
        else if(key!=="Tab") return;
        e.preventDefault();
        return;
      }
      if (warning()) {
        if (key==="Escape") {e.preventDefault();send("cancel");}
        else if (key==="Tab") {
          e.preventDefault();
          warning().querySelector(document.activeElement?.matches(".cancel")?".confirm":".cancel").focus();
        } else if (key!=="Enter" && key!==" ") e.preventDefault();
        return;
      }
      if (query()) {
        if (key==="Escape") {e.preventDefault();send("endfind");}
        else if (key==="Enter") {e.preventDefault();search(!shift);}
        else if (action==="copy" || action==="palette") {e.preventDefault();execute(action);}
        return;
      }
      if (action && (!(action.move || action.adjust) || surface?.querySelector(".split"))) {
        e.preventDefault();
        if (!e.repeat || action.move || action.adjust) execute(action);
      } else if (ctrl && ["+","=","-","0"].includes(key)) {
        e.preventDefault();
        size=key==="0" ? window.glittyFont.size : Math.max(10,Math.min(32,size+(key==="-"?-1:1)));
        measure();
      } else if (shift && (key==="PageUp" || key==="PageDown")) {
        e.preventDefault();
        const lines = (surface?.querySelector(".focused .viewport")?.clientHeight || height)/height;
        send({scroll:Math.max(1,Math.floor(lines)-1)*(key==="PageUp"?1:-1)});
      } else if (shift && key==="Insert") {
        e.preventDefault();send("paste");
      } else if (!all && !ctrl && !alt && !e.metaKey && Array.from(key).length===1) {
        if (document.activeElement!==editor) focus();
      } else if (!e.metaKey && !(alt && key==="F4")) {
        e.preventDefault();sendKey(e,key);
      }
    },true);
    document.addEventListener("paste",e=>{
      if (e.target!==query() && !menu.open && !inspection.open && !chrome?.open) {e.preventDefault();send("paste");}
    });
    document.addEventListener("contextmenu",e=>e.preventDefault());
    document.addEventListener("click",e=>{
      const button=e.target.closest("button");
      if (button?.matches(".palette")) execute("palette");
      else if (button?.matches(".sensitive,.regex")) {
        if (button.matches(".sensitive")) sensitive=!sensitive;
        else regex=!regex;
        button.setAttribute("aria-pressed",String(button.matches(".sensitive")?sensitive:regex));
        clearResults();
      } else if (button?.matches(".older,.newer")) search(button.matches(".older"));
      if (!e.target.closest("input,textarea")) focus();
    });
    window.addEventListener("focus",()=>{focus();send({focus:true});});
    window.addEventListener("blur",()=>send({focus:false}));
    function pointer(view,e,button,clicks,release=false,wheel=0) {
      const id=view.closest(".pane")?.className.match(/\bpane-(\d+)\b/);
      if (!id || !width) return;
      const r=view.getBoundingClientRect();
      send({pointer:{pane:Number(id[1]),...glittyControls.cell(r,width,height,e),
                     clicks,button,release,shift:e.shiftKey,ctrl:e.ctrlKey,alt:e.altKey,wheel}});
    }
    let resize=null, pending=0;
    function sendDrag() {
      pending=0;
      if(resize) send({drag:resize});
    }
    document.addEventListener("pointerdown",e=>{
      const id=e.target.closest(".divider")?.className.match(/handle-(\d+)/);
      if(!id || e.button!==0 || warning() || menu.open) return;
      e.preventDefault();
      surface.setPointerCapture(e.pointerId);
      resize=[Number(id[1])];
      surface.style.cursor=getComputedStyle(e.target).cursor;
    });
    function position(e) {
      const r=surface.getBoundingClientRect();
      resize=[resize[0],Math.max(0,Math.round(e.clientX-r.left)),Math.max(0,Math.round(e.clientY-r.top))];
    }
    document.addEventListener("pointermove",e=>{
      if(!resize) return;
      position(e);
      if(!pending) pending=requestAnimationFrame(sendDrag);
    });
    function release(e) {
      if(!resize) return;
      cancelAnimationFrame(pending);
      pending=0;
      if(e.type==="pointerup" && resize.length===3) { position(e);sendDrag(); }
      resize=null;
      surface.style.cursor="";
    }
    for(const type of ["pointerup","pointercancel","lostpointercapture","blur"]) window.addEventListener(type,release);
    let drag=null;
    document.addEventListener("mousedown",e=>{
      const view=e.target.closest(".viewport");
      if (!view || e.button>2 || warning()) return;
      if (query()) send("endfind");
      e.preventDefault();focus();
      drag={view,button:e.button};
      pointer(view,e,e.button,e.detail || 1);
    });
    document.addEventListener("mousemove",e=>{
      if (drag && e.buttons) pointer(drag.view,e,32+drag.button,0);
    });
    document.addEventListener("mouseup",e=>{
      if (drag) pointer(drag.view,e,drag.button,0,true);
      drag=null;
    });
    window.addEventListener("blur",()=>{drag=null;});
    window.addEventListener("wheel",e=>{
      const view=e.target.closest(".viewport");
      if (!view || warning()) return;
      e.preventDefault();
      if (e.deltaY) pointer(view,e,0,0,false,-Math.sign(e.deltaY)*Math.max(1,Math.min(12,Math.round(Math.abs(e.deltaY)/35))));
    },{passive:false});
  });
})();
