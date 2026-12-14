// Invoked by the ignored Rust integration test. Only synthetic metadata is used.
import { createRequire } from "node:module";
import { readFileSync } from "node:fs";
import assert from "node:assert/strict";
import vm from "node:vm";
const WS = createRequire(import.meta.url)("ws");
const url = new URL(readFileSync(0,"utf8").trim());
const html = await (await fetch(url.origin + url.search)).text();
const script = html.split("<script>")[1].split("</script>")[0];
const storage = new Map();
let socket;
function phone(){
const ctx = vm.createContext({
  location:url, crypto, TextEncoder, TextDecoder, Blob, setTimeout, clearTimeout,
  sessionStorage:{getItem:k=>storage.get(k), setItem:(k,v)=>storage.set(k,v)},
  WebSocket:class extends WS {
    constructor(s){super(s,{origin:url.origin});socket=this;}
  },
});
return vm.runInContext(script.slice(0,script.indexOf("const relay="))+"\nonline",ctx);
}
const remote=phone();
const {key}=await remote.request({action:"pair"},remote.invite);
assert.equal(key.length,32);
const state=await remote.request({action:"state"},key);
assert.equal(state.title,"Synthetic");
url.hash="";
const first=socket;
const resumed=phone();
const pause=await resumed.request({action:"pause"},key);
assert.equal(pause.playing,false);
assert.notEqual(first,socket);
await assert.rejects(resumed.request({action:"next"},"wrong"),e=>e===403);
// This synthetic command tells the desktop fixture to end the session.
await assert.rejects(resumed.request({action:"previous"},key),e=>e===410);
process.exit(0);
