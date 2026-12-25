// Dashboard keys, on a separate server with a password (port 3949): a key
// made in Settings → Security reads /api/dashboard and its lists, opens
// nothing else, is kept only as a hash, and stops when revoked there.
import puppeteer from "npm:puppeteer-core@23.11.1";
const S = Deno.args[0];
const sleep = (ms: number) => new Promise((r) => setTimeout(r, ms));
const PORT = 3949;
const BASE = `http://127.0.0.1:${PORT}`;
const PW = "dash pass";
const DATA = `${S}/dashboard-data`;
const sh = (cmd: string) => new Deno.Command("bash", { args: ["-c", cmd] }).outputSync();
sh(`mkdir -p ${DATA}; (BLOCKSEQ_DATA=${DATA} BLOCKSEQ_ADDR=127.0.0.1:${PORT} BLOCKSEQ_PASSWORD='${PW}' nohup ${Deno.env.get("BLOCKSEQ_BIN") ?? "./target/debug/blockseq"} > ${S}/dashboard-server.log 2>&1 &)`);
for (let i = 0; i < 40; i++) { try { if ((await fetch(`${BASE}/api/health`)).ok) break; } catch { /* starting */ } await sleep(250); }
const get = (path: string, headers: Record<string, string> = {}) => fetch(`${BASE}${path}`, { headers });
try {
  const browser = await puppeteer.launch({ executablePath: Deno.env.get("CHROME") ?? "/usr/bin/google-chrome-stable", headless: true, args: ["--no-sandbox"] });
  const p = await browser.newPage();
  p.on("pageerror", (e) => console.log("PAGEERROR:", e.message));
  p.on("dialog", (d) => d.accept());
  await p.goto(`${BASE}/`, { waitUntil: "load" });
  await p.type("#password", PW); await p.keyboard.press("Enter");
  await p.waitForNavigation({ waitUntil: "load" }).catch(() => {});
  await p.waitForSelector("#open-settings");
  // Something to count: a journal page for today with a task and a note.
  const saved = await p.evaluate(async () => {
    const d = new Date();
    const months = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
    const n = d.getDate();
    const th = n % 10 === 1 && n !== 11 ? "st" : n % 10 === 2 && n !== 12 ? "nd" : n % 10 === 3 && n !== 13 ? "rd" : "th";
    const name = `${months[d.getMonth()]} ${n}${th}, ${d.getFullYear()}`;
    const r = await fetch(`/api/page?name=${encodeURIComponent(name)}`, {
      method: "PUT", headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ base_version: 0, blocks: [
        { id: "t1", parent_id: null, content: "TODO Call [[Ada]]", collapsed: false },
        { id: "n1", parent_id: null, content: "a note", collapsed: false },
      ] }),
    });
    return r.status;
  });
  console.log("notes saved:", saved === 200);

  await p.click("#open-settings"); await sleep(300);
  await p.evaluate(() => ([...document.querySelectorAll(".settings-nav button, .settings-nav a")].find((b) => /security/i.test(b.textContent || "")) as HTMLElement)?.click());
  await p.waitForSelector(".dashboard-keys", { timeout: 5000 }).catch(() => {});
  console.log("empty at first:", ((await p.$eval(".dashboard-keys", (e: any) => e.innerText).catch(() => "")) as string).includes("No dashboard keys yet"));
  await p.type(".dashboard-name", "Homepage");
  await p.evaluate(() => ([...document.querySelectorAll("button")].find((b) => b.textContent === "Create dashboard key") as HTMLElement).click());
  await p.waitForSelector(".dashboard-key", { timeout: 5000 }).catch(() => {});
  const key = (await p.$eval(".dashboard-key", (e: any) => e.textContent).catch(() => "")) as string;
  console.log("key shown once:", /^bsqd_[0-9a-f]{64}$/.test(key));
  await p.screenshot({ path: `${S}/dashboard-key.png` });
  await p.evaluate(() => ([...document.querySelectorAll(".dashboard-made button")].find((b) => b.textContent === "Done") as HTMLElement).click());
  await sleep(300);
  console.log("key hidden after Done:", !(await p.$(".dashboard-key")));
  console.log("settings lists it:", ((await p.$eval(".dashboard-keys", (e: any) => e.innerText)) as string).includes("Homepage"));

  const k = { "x-api-key": key };
  const r = await get("/api/dashboard", k);
  const d = await r.json();
  console.log("key reads the totals:", r.status === 200 && d.tasks_open === 1 && d.status_todo === 1 && d.tasks_done === 0 && d.journal_today === 2 && d.workbook === "Main", JSON.stringify(d));
  const tasks = await (await get("/api/dashboard/tasks?idle=Nothing", k)).json();
  console.log("key reads the tasks:", tasks.items[0]?.text === "Call Ada" && tasks.items[0]?.label === "Today", JSON.stringify(tasks));
  const recent = await (await get("/api/dashboard/recent", { authorization: `Bearer ${key}` })).json();
  console.log("bearer works too:", recent.items?.length === 1);
  const pages = await (await get("/api/dashboard/recent?journals=false&idle=None", k)).json();
  console.log("journals can be left out:", pages.items?.length === 1 && pages.items[0].line === "None");
  console.log("not the rest of the API:", (await get("/api/pages", k)).status === 401 && (await get("/api/pages", { authorization: `Bearer ${key}` })).status === 401);
  console.log("not key management:", (await get("/api/dashboard-keys", k)).status === 401);
  console.log("not as a password:", (await get("/api/pages", { authorization: `Basic ${btoa(`x:${key}`)}` })).status === 401);
  console.log("wrong key refused:", (await get("/api/dashboard", { "x-api-key": "bsqd_nope" })).status === 401);
  console.log("nothing without a key:", (await get("/api/dashboard")).status === 401);
  console.log("key file holds no key:", !(await Deno.readTextFile(`${DATA}/dashboard-keys.json`)).includes(key));

  await p.evaluate(() => ([...document.querySelectorAll(".dashboard-keys .device-row button")].find((b) => b.textContent === "Revoke") as HTMLElement).click());
  await sleep(1000);
  console.log("revoked key refused:", (await get("/api/dashboard", k)).status === 401);
  console.log("list empty again:", ((await p.$eval(".dashboard-keys", (e: any) => e.innerText)) as string).includes("No dashboard keys yet"));
  await browser.close();
} finally {
  sh(`kill $(ss -ltnp | grep ':${PORT} ' | grep -o 'pid=[0-9]*' | cut -d= -f2) 2>/dev/null`);
}
