// Capture keys, on a separate server with a password (port 3950): a key made
// in Settings → Security adds a line to the end of today's journal and opens
// nothing else, an open tab shows the line, and it stops when revoked.
import puppeteer from "npm:puppeteer-core@23.11.1";
const S = Deno.args[0];
const sleep = (ms: number) => new Promise((r) => setTimeout(r, ms));
const PORT = 3950;
const BASE = `http://127.0.0.1:${PORT}`;
const PW = "capture pass";
const DATA = `${S}/capture-data`;
const sh = (cmd: string) => new Deno.Command("bash", { args: ["-c", cmd] }).outputSync();
sh(`mkdir -p ${DATA}; (BLOCKSEQ_DATA=${DATA} BLOCKSEQ_ADDR=127.0.0.1:${PORT} BLOCKSEQ_PASSWORD='${PW}' nohup ${Deno.env.get("BLOCKSEQ_BIN") ?? "./target/debug/blockseq"} > ${S}/capture-server.log 2>&1 &)`);
for (let i = 0; i < 40; i++) { try { if ((await fetch(`${BASE}/api/health`)).ok) break; } catch { /* starting */ } await sleep(250); }
const call = (method: string, path: string, headers: Record<string, string> = {}, body?: unknown) =>
  fetch(`${BASE}${path}`, { method, headers: { ...(body === undefined ? {} : { "content-type": "application/json" }), ...headers }, body: body === undefined ? undefined : JSON.stringify(body) });
const owner = { authorization: `Basic ${btoa(`x:${PW}`)}` };
try {
  const browser = await puppeteer.launch({ executablePath: Deno.env.get("CHROME") ?? "/usr/bin/google-chrome-stable", headless: true, args: ["--no-sandbox"] });
  const p = await browser.newPage();
  p.on("pageerror", (e) => console.log("PAGEERROR:", e.message));
  p.on("dialog", (d) => d.accept());
  await p.goto(`${BASE}/`, { waitUntil: "load" });
  await p.type("#password", PW); await p.keyboard.press("Enter");
  await p.waitForNavigation({ waitUntil: "load" }).catch(() => {});
  await p.waitForSelector("#open-settings");
  await p.click("#open-settings"); await sleep(300);
  await p.evaluate(() => ([...document.querySelectorAll(".settings-nav button, .settings-nav a")].find((b) => /security/i.test(b.textContent || "")) as HTMLElement)?.click());
  await p.waitForSelector(".capture-keys p", { timeout: 5000 }).catch(() => {});
  console.log("empty at first:", ((await p.$eval(".capture-keys", (e: any) => e.innerText).catch(() => "")) as string).includes("No capture keys yet"));
  await p.type(".capture-name", "Homepage box");
  await p.evaluate(() => ([...document.querySelectorAll("button")].find((b) => b.textContent === "Create capture key") as HTMLElement).click());
  await p.waitForSelector(".capture-key", { timeout: 5000 }).catch(() => {});
  const key = (await p.$eval(".capture-key", (e: any) => e.textContent).catch(() => "")) as string;
  console.log("key shown once:", /^bsqc_[0-9a-f]{64}$/.test(key));
  await p.$eval(".capture-key", (e: any) => e.scrollIntoView({ block: "center" }));
  await p.screenshot({ path: `${S}/capture-key.png` });
  await p.setViewport({ width: 390, height: 844 }); await sleep(300);
  await p.$eval(".capture-key", (e: any) => e.scrollIntoView({ block: "center" }));
  await p.screenshot({ path: `${S}/capture-key-phone.png` });
  await p.setViewport({ width: 1280, height: 800 });
  console.log("listed apart from dashboard keys:", ((await p.$eval(".capture-keys", (e: any) => e.innerText)) as string).includes("Homepage box") && ((await p.$eval(".dashboard-keys", (e: any) => e.innerText)) as string).includes("No dashboard keys yet"));

  const k = { "x-api-key": key };
  const first = await call("POST", "/api/capture", k, { text: "TODO call [[Ada]]" });
  const said = await first.json();
  console.log("key adds a line:", first.status === 201 && said.ok === true, JSON.stringify(said));
  console.log("reply says nothing of the notes:", Object.keys(said).sort().join() === "ok,page");
  const journal = async () => (await (await call("GET", `/api/page?name=${encodeURIComponent(said.page)}`, owner)).json());

  // An open tab on today's journal shows the next line without a reload.
  const tab = await browser.newPage();
  tab.on("pageerror", (e) => console.log("PAGEERROR:", e.message));
  await tab.goto(`${BASE}/`, { waitUntil: "load" });
  await tab.waitForFunction(() => document.body.innerText.includes("call"), { timeout: 5000 }).catch(() => {});
  const bearer = await call("POST", "/api/capture", { authorization: `Bearer ${key}` }, { text: "- second\r\n- line\nid:: forged" });
  console.log("bearer works too:", bearer.status === 201);
  const live = await tab.waitForFunction(() => document.body.innerText.includes("second"), { timeout: 5000 }).then(() => true, () => false);
  console.log("open tab shows it:", live);
  let j = await journal();
  console.log("one line, one block, at the end:", j.blocks.length === 2 && j.blocks[0].content === "TODO call [[Ada]]" && !j.blocks[1].content.includes("\n") && j.blocks[1].parent_id === null, JSON.stringify(j.blocks.map((b: any) => b.content)));

  // Many at once: none may be lost.
  const many = await Promise.all([...Array(20)].map((_, i) => call("POST", "/api/capture", k, { text: `burst ${i}.` })));
  j = await journal();
  console.log("none lost in a burst:", many.every((r) => r.status === 201) && [...Array(20)].every((_, i) => j.blocks.some((b: any) => b.content === `burst ${i}.`)) && j.blocks.length === 22);

  // A line arriving in the middle of typing: the line stays, the save is
  // refused as a conflict, and the typed text stays in the tab to choose.
  await sleep(1500); // the tab redraws after the burst
  const rows = await tab.$$(".outline .content");
  await rows[1].click(); await tab.keyboard.press("End"); await tab.keyboard.type(" typed", { delay: 0 });
  await call("POST", "/api/capture", k, { text: "while typing" });
  await tab.keyboard.type(" here", { delay: 0 });
  await tab.waitForSelector(".conflict", { timeout: 5000 }).catch(() => {});
  j = await journal();
  const texts = j.blocks.map((b: any) => b.content);
  console.log("capture survives an edit under way:", texts.includes("while typing"));
  const inTab = await tab.evaluate(() => document.body.innerText + [...document.querySelectorAll("textarea")].map((e) => e.value).join("\n"));
  console.log("the tab asks and keeps the edit:", !!(await tab.$(".conflict")) && inTab.includes("typed here"));
  await tab.screenshot({ path: `${S}/capture-editing.png` });

  const refused = async (method: string, path: string, body?: unknown) => {
    const a = (await call(method, path, k, body)).status, b = (await call(method, path, { authorization: `Bearer ${key}` }, body)).status;
    if (a !== 401 || b !== 401) console.log("  opened:", method, path, a, b);
    return a === 401 && b === 401;
  };
  const page = `/api/page?name=${encodeURIComponent(said.page)}`;
  console.log("cannot read notes:", (await refused("GET", page)) && (await refused("GET", "/api/pages")) && (await refused("GET", "/api/search?q=Ada")) && (await refused("GET", "/api/export")));
  console.log("cannot change or delete:", (await refused("PUT", page, { base_version: 0, blocks: [] })) && (await refused("DELETE", page)));
  console.log("not key management:", (await refused("GET", "/api/capture-keys")) && (await refused("POST", "/api/capture-keys", { name: "x" })));
  console.log("no reading on its own address:", (await call("GET", "/api/capture", k)).status === 405);
  // On a dashboard address it is a wrong key (those count toward the limit).
  console.log("not the dashboard:", (await call("GET", "/api/dashboard", k)).status === 401);
  const dash = (await (await call("POST", "/api/dashboard-keys", owner, { name: "d" })).json()).key;
  console.log("a dashboard key cannot capture:", (await call("POST", "/api/capture", { "x-api-key": dash }, { text: "no" })).status === 401);
  console.log("wrong key refused:", (await call("POST", "/api/capture", { "x-api-key": "bsqc_nope" }, { text: "no" })).status === 401);
  console.log("nothing without a key:", (await call("POST", "/api/capture", {}, { text: "no" })).status === 401);
  console.log("other sites refused:", (await call("POST", "/api/capture", { ...k, origin: "https://evil.example" }, { text: "no" })).status === 403);
  console.log("empty and long refused:", (await call("POST", "/api/capture", k, { text: " \n " })).status === 400 && (await call("POST", "/api/capture", k, { text: "x".repeat(2001) })).status === 400);
  console.log("huge body refused:", (await call("POST", "/api/capture", k, { text: "x".repeat(40000) })).status === 413);
  j = await journal();
  console.log("refusals added nothing:", !j.blocks.some((b: any) => b.content === "no") && j.blocks.length === 23);
  console.log("key file holds no key:", !(await Deno.readTextFile(`${DATA}/capture-keys.json`)).includes(key));
  const mirror = new TextDecoder().decode(sh(`cat ${DATA}/journals/*.md`).stdout);
  console.log("in the Markdown file:", mirror.includes("- TODO call [[Ada]]") && mirror.includes("- while typing"));

  await p.bringToFront();
  await p.evaluate(() => ([...document.querySelectorAll(".capture-keys .device-row button")].find((b) => b.textContent === "Revoke") as HTMLElement).click());
  await sleep(1000);
  console.log("revoked key refused:", (await call("POST", "/api/capture", k, { text: "no" })).status === 401);
  await browser.close();
} finally {
  sh(`kill $(ss -ltnp | grep ':${PORT} ' | grep -o 'pid=[0-9]*' | cut -d= -f2) 2>/dev/null`);
}
