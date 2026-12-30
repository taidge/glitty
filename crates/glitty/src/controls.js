// Pure event translation shared by the WebView and Node regression tests.
globalThis.glittyControls = {
  tabRange(count, active, available) {
    // Keep whole tabs visible, reserve room for the controls and the drag region.
    const slots=Math.max(1,Math.min(count,Math.floor((available+2)/164)));
    const start=Math.max(0,Math.min(count-slots,active-Math.floor(slots/2)));
    const width=Math.min(188,Math.max(0,Math.floor((available+2)/slots)-2));
    return {start,end:start+slots,width};
  },
  tabDrop(rects,x) {
    // A stable target ID survives concurrent tab changes. Drop before the
    // next midpoint, or after the last tab when the pointer passes it.
    const next=rects.find(r=>x<(r.left+r.right)/2);
    const target=next||rects.at(-1);
    return target && {id:target.id,after:!next,line:next?target.left:target.right};
  },
  chord(e) {
    const code = /^Key[A-Z]$/.test(e.code) ? e.code.slice(3) : e.code;
    return [e.ctrlKey && "Ctrl", e.altKey && "Alt", e.shiftKey && "Shift", code]
      .filter(Boolean).join("+");
  },
  filter(commands, query) {
    const words = query.trim().toLowerCase().split(/\s+/);
    return commands.filter(([id, label, key]) => id !== "palette" &&
      words.every(word => (label + " " + key + " " + id).toLowerCase().includes(word)));
  },
  cell(rect, width, height, e) {
    const x = Math.max(0, (e.clientX - rect.left) / width);
    const y = Math.max(0, (e.clientY - rect.top) / height);
    return {col:Math.floor(x), row:Math.floor(y), right:x % 1 >= .5};
  },
  // A composition commit may be followed by a duplicate input event.
  // A new physical keystroke or composition always starts a fresh commit.
  composition(send) {
    let commit = null;
    return {
      composing:false,
      start() { this.composing = true; commit = null; },
      key() { if(!this.composing) commit = null; },
      end(value) {
        this.composing = false;
        commit = value;
        if(value) send(value);
      },
      input(value, composing) {
        if(this.composing || composing) return;
        if(value && value !== commit) send(value);
        commit = null;
      }
    };
  }
};
