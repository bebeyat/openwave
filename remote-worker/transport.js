// Self-contained for inclusion in the phone page. Keys never enter a request URL.
export function connectRemote() {
  const enc = new TextEncoder(), dec = new TextDecoder();
  const storage = {
    read(k) { try { return sessionStorage.getItem(k); } catch { return null; } },
    save(k,v) { try { sessionStorage.setItem(k,v); } catch {} }
  };
  const [secret,invite] = location.hash.slice(1).split(".");
  const hex = secret || storage.read("ow-secret");
  if (!hex || !/^[0-9a-f]{64}$/.test(hex)) return {invite:"", request:async()=>{throw 410}};
  storage.save("ow-secret",hex);
  const raw = Uint8Array.from(hex.match(/../g), s=>parseInt(s,16));
  const client=(!invite && storage.read("ow-client")) || crypto.randomUUID();
  storage.save("ow-client",client);
  const cipher = crypto.subtle.importKey("raw",raw,"AES-GCM",false,["encrypt","decrypt"]);
  const room = crypto.subtle.digest("SHA-256",raw).then(buf =>
    Array.from(new Uint8Array(buf),n=>n.toString(16).padStart(2,"0")).join(""));
  let seq = invite ? 0 : Number(storage.read("ow-seq") || 0);
  let socket, connecting, closed = false;
  const pending = new Map();

  async function open() {
    if (closed) throw 410;
    if (socket?.readyState===1) return socket;
    if (connecting) return connecting;
    connecting = (async()=>{
      const ws = new WebSocket("wss://"+location.host+"/v1/phone/"+await room+"?client="+client);
      ws.binaryType="arraybuffer";
      socket=ws;
      return new Promise((resolve,reject)=>{
        const timeout=setTimeout(()=>{ws.close();reject(408)},10000);
        ws.onopen=()=>{clearTimeout(timeout);resolve(ws)};
        ws.onclose=e=>{
          clearTimeout(timeout);
          if(socket!==ws)return;
          closed=e.code===4001 || e.code===4003;
          const status=closed?410:503;
          reject(status);
          for(const p of pending.values())p.reject(status);
          pending.clear();
        };
        ws.onmessage=async e=>{
          try {
            const frame=new Uint8Array(e.data);
            const data=await crypto.subtle.decrypt({name:"AES-GCM",iv:frame.subarray(0,12),
              additionalData:enc.encode("ow-response-v1")},await cipher,frame.subarray(12));
            const view=new DataView(data);
            const id=Number(view.getBigUint64(0)), status=view.getUint16(8);
            const p=pending.get(id);
            if(!p)return;
            pending.delete(id);
            if(status!==200) p.reject(status);
            else if (p.art) {
              const mime = {255:"image/jpeg",137:"image/png",82:"image/webp"}[view.getUint8(10)];
              p.resolve(new Blob([data.slice(10)], {type:mime}));
            } else p.resolve(JSON.parse(dec.decode(data.slice(10))));
          } catch { ws.close(4002,"Invalid response"); }
        };
      });
    })();
    try { return await connecting; } finally { connecting=null; }
  }

  // Serialize encryption and sends so sequence numbers arrive in order even
  // when artwork and a playback command are requested together.
  let sending=Promise.resolve();
  function request(body,token) {
    return new Promise((resolve,reject)=>{
      sending=sending.then(async()=>{
        const ws=await open();
        const id=++seq;
        storage.save("ow-seq",String(id));
        const iv=crypto.getRandomValues(new Uint8Array(12));
        const bytes=await crypto.subtle.encrypt({name:"AES-GCM",iv,
          additionalData:enc.encode("ow-command-v1")},await cipher,
          enc.encode(JSON.stringify({id,token,body})));
        const frame=new Uint8Array(12+bytes.byteLength);
        frame.set(iv);frame.set(new Uint8Array(bytes),12);
        if(ws.readyState!==1)throw 503;
        const timer=setTimeout(()=>{pending.delete(id);reject(408);if(body.action!=="art")ws.close()},15000);
        pending.set(id,{art:body.action==="art",
          resolve:v=>{clearTimeout(timer);resolve(v)},
          reject:e=>{clearTimeout(timer);reject(e)}});
        ws.send(frame);
      }).catch(reject);
    });
  }
  return {invite,request};
}
