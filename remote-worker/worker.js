import { DurableObject } from "cloudflare:workers";
import template from "../src/features/remote/phone.html";
import bundle from "./labels.json";
const {labels,transport,mark,font,ext}=bundle;
const page = template.replace("__FONT_LICENSE__",()=>bundle.license).replace("__MARK__",mark).replace("__FONT__",font).replace("__EXT__",ext);

export default {
  async fetch(request, env) {
    const url = new URL(request.url);
    if (request.method !== "GET") return new Response(null, {status:405});
    const match = /^\/v1\/(host|phone)\/([a-f0-9]{64})$/.exec(url.pathname);
    if (match && request.headers.get("Upgrade")?.toLowerCase() === "websocket") {
      const origin = request.headers.get("Origin");
      if (match[1] === "phone" ? origin !== url.origin : origin !== null)
        return new Response(null, {status:403});
      return env.ROOMS.getByName(match[2]).fetch(request);
    }
    if (url.pathname !== "/") return new Response(null, {status:404});
    const lang = url.searchParams.get("lang") || "en";
    const code = Object.hasOwn(labels,lang) ? lang : "en";
    const html = page.replace("__LANG__", code)
      .replace("__LABELS__", () => JSON.stringify(labels).replaceAll("<","\\u003c"))
      .replace("/* ONLINE */", () => "const online = (" + transport + ")();");
    return new Response(html, {headers:{
      "Content-Type":"text/html; charset=utf-8", "Cache-Control":"no-store",
      "Referrer-Policy":"no-referrer", "X-Content-Type-Options":"nosniff",
      "Content-Security-Policy":"default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; img-src blob: data:; font-src data:; media-src blob:; connect-src wss://" + url.host + "; frame-ancestors 'none'; base-uri 'none'; form-action 'none'"
    }});
  }
};

// No storage. Only one desktop and one browser may occupy a room.
export class Room extends DurableObject {
  async fetch(request) {
    const role = new URL(request.url).pathname.split("/")[2];
    const live = tag => this.ctx.getWebSockets(tag).some(s => s.readyState === 1);
    const client = new URL(request.url).searchParams.get("client");
    const tag = role === "phone" && /^[a-f0-9-]{36}$/.test(client) ? client : null;
    if (live(role)) {
      // Reclaim this tab's connection after a Wi-Fi / cellular handoff.
      const previous = this.ctx.getWebSockets(role).filter(s=>s.readyState===1);
      if (!tag || previous.some(s=>!this.ctx.getTags(s).includes(tag)))
        return new Response(null, {status:409});
      for (const socket of previous) socket.close(4003,"Reconnected");
    }
    if (role === "phone" && !live("host")) return new Response(null, {status:410});
    const pair = new WebSocketPair();
    this.ctx.acceptWebSocket(pair[1],tag ? [role,tag] : [role]);
    return new Response(null,{status:101,webSocket:pair[0]});
  }

  webSocketMessage(socket, bytes) {
    const host = this.ctx.getTags(socket)[0] === "host";
    if (!(bytes instanceof ArrayBuffer) || bytes.byteLength < 28 ||
        bytes.byteLength > (host ? 1600000 : 16384)) {
      socket.close(1008,"Invalid frame");
      return;
    }
    for (const peer of this.ctx.getWebSockets(host ? "phone":"host")) {
      if (peer.readyState === 1) peer.send(bytes);
    }
  }

  webSocketClose(socket) {
    if (this.ctx.getTags(socket)[0] === "host") {
      for (const peer of this.ctx.getWebSockets("phone")) peer.close(4001,"Session ended");
    }
    if (socket.readyState === 2) socket.close(1000);
  }

  webSocketError(socket) { this.webSocketClose(socket); }
}
