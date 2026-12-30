const test = require("node:test");
const assert = require("node:assert/strict");
require("./controls.js");
const controls = globalThis.glittyControls;
test("IME preedit, duplicate delivery, cancellation and repeated characters", () => {
  const out = [];
  const ime = controls.composition(value => out.push(value));
  ime.start();
  ime.input("zhong", true);
  ime.end("中");
  ime.input("中", false);
  ime.start();
  ime.end("");
  ime.start();
  ime.end("中");
  ime.key();
  ime.input("中", false);
  assert.deepEqual(out, ["中","中","中"]);
});
test("hit testing uses fractional CSS coordinates across scale factors", () => {
  for(const scale of [1,1.5,2]) {
    const w = 8.796875, h = 22;
    const rect = {left:17.25,top:58.5};
    const clientX = Math.round((rect.left + 73.8*w)*scale)/scale;
    const clientY = Math.round((rect.top + 7.2*h)*scale)/scale;
    assert.deepEqual(controls.cell(rect,w,h,{clientX,clientY}),{col:73,row:7,right:true});
  }
});
test("command search includes labels, shortcuts and ids", () => {
  const commands = require("./commands.json");
  assert.deepEqual(controls.filter(commands,"RIGHT split").map(c=>c[0]),["split-right"]);
  assert.equal(controls.filter(commands,"Ctrl+Shift+ArrowUp")[0][0],"previous-prompt");
  assert.equal(controls.filter(commands,"palette").length,0);
  assert.equal(controls.chord({ctrlKey:true,shiftKey:true,code:"KeyP"}),"Ctrl+Shift+P");
  assert.equal(controls.chord({altKey:true,code:"ArrowLeft"}),"Alt+ArrowLeft");
});

test("whole tabs fit and the focused tab stays visible",()=>{
  for(const width of [95,143,298,360,601,1200]){
    for(let active=0;active<12;active++){
      const {start,end,width:w}=controls.tabRange(12,active,width);
      assert.ok(start<=active && active<end && end<=12 && start>=0);
      assert.ok((end-start)*(w+2)-2<=width);
    }
  }
});

test("tab drops use midpoints and stable IDs, including both outside edges",()=>{
  const boxes=[{id:21,left:10,right:110},{id:4,left:112,right:212}];
  assert.equal(controls.tabDrop([],20),undefined);
  assert.deepEqual(controls.tabDrop(boxes,-20),{id:21,after:false,line:10});
  assert.deepEqual(controls.tabDrop(boxes,60),{id:4,after:false,line:112});
  assert.deepEqual(controls.tabDrop(boxes,251),{id:4,after:true,line:212});
});
