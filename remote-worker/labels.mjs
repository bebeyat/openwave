import { readFileSync, readdirSync, writeFileSync } from "node:fs";
const dir = "../assets/locales/";
const labels = {};
const keys = [...readFileSync("../src/features/remote/mod.rs","utf8")
  .split("let labels = [")[1].split("];")[0].matchAll(/"([\w.]+)"/g)].map(m => m[1]);
for (const file of readdirSync(dir).filter(f => f.endsWith(".json"))) {
  const dict = JSON.parse(readFileSync(dir + file, "utf8"));
  labels[file.slice(0, -5)] = Object.fromEntries(keys.map(k => [k, dict[k]]));
}
const transport = readFileSync("transport.js","utf8").replace("export function", "function");
const asset = path => readFileSync("../assets/" + path).toString("base64");
const mark = asset("branding/openwave-emblem.png");
const font = asset("fonts/plus-jakarta-sans-latin-wght-normal.woff2");
const ext = asset("fonts/plus-jakarta-sans-latin-ext-wght-normal.woff2");
const license = readFileSync("../licenses/PlusJakartaSans-OFL-1.1.txt","utf8");
writeFileSync("labels.json", JSON.stringify({labels,transport,mark,font,ext,license}));
