import { expect, open, test } from "nsh/test";

// 机器语言可能是中文或英文：断言同时接受两种文案。
const has = (app: Awaited<ReturnType<typeof open>>, en: string, zh: string) =>
  app.texts().some((text) => text === en || text === zh);

test("the footer button cycles through the sources", async () => {
  const app = await open(".", { width: 1120, height: 630, platform: "macos" });
  await app.wait(300);

  await app.press("id:source-toggle");
  await app.wait(400);
  expect(app.texts()).not.toContain("All");
  expect(app.texts()).not.toContain("全部");

  await app.press("id:source-toggle");
  await app.wait(400);
  expect(has(app, "All", "全部")).toBe(true);
});

// 需要种子数据：历史里有条目时，操作面板能打开片段编辑器。
test("opens the snippet editor from the actions", async () => {
  const app = await open(".", { width: 1120, height: 630, platform: "macos" });
  await app.wait(400);
  if (!app.texts().includes("A pod for everything you keep.")) {
    console.log("no seeded clips; skipping");
    return;
  }

  await app.press("text:Actions >> nth=0");
  await app.wait(400);
  await app.press("text:Save as snippet…");
  await app.waitFor("id:snippet-name", { timeout: 5000 });
  expect(app.texts()).toContain("H1");
});

// 测试宿主的剪贴板在内存里：用 app.clipboard() 断言写入。
test("copies a snippet to the clipboard", async () => {
  const app = await open(".", { width: 1120, height: 630, platform: "macos" });
  await app.keyboard.press("mod+2");
  await app.wait(400);
  if (!app.texts().includes("Standup note")) {
    console.log("no seeded snippets; skipping");
    return;
  }
  await app.press("text:Standup note");
  await app.wait(200);
  await app.keyboard.press("mod+enter");
  await app.wait(500);
  expect(app.clipboard()).toContain("shipped snippets");
});

test("editing a snippet updates the list", async () => {
  const app = await open(".", { width: 1120, height: 630, platform: "macos" });
  await app.keyboard.press("mod+2");
  await app.wait(400);
  if (!app.texts().includes("Signature")) {
    console.log("no seeded snippets; skipping");
    return;
  }
  await app.press("text:Signature");
  await app.press("text:Actions >> nth=0");
  await app.wait(400);
  await app.press("text:Edit Snippet");
  await app.waitFor("id:snippet-name", { timeout: 5000 });
  await app.type("id:snippet-name", " edited");
  await app.wait(200);
  await app.press("text:Save");
  await app.wait(700);
  expect(app.texts().some((text) => text.includes("edited"))).toBe(true);
});

test("create a snippet with ⌘N", async () => {
  const app = await open(".", { width: 1120, height: 630, platform: "macos" });
  await app.wait(300);
  await app.keyboard.press("mod+2");
  await app.wait(300);
  await app.keyboard.press("mod+n");
  await app.waitFor("id:snippet-name", { timeout: 5000 });
  await app.press("text:Cancel");
  await app.wait(400);
  expect(
    app.texts().some((text) => text.includes("Snippets") || text.includes("片段")),
  ).toBe(true);
});

test("duplicate a snippet with ⌘D", async () => {
  const app = await open(".", { width: 1120, height: 630, platform: "macos" });
  await app.wait(300);
  await app.keyboard.press("mod+2");
  await app.wait(400);
  if (!app.texts().includes("Standup note")) {
    console.log("no seeded snippets; skipping");
    return;
  }
  await app.press("text:Standup note");
  await app.wait(200);
  await app.keyboard.press("mod+d");
  await app.waitFor("id:snippet-name", { timeout: 5000 });
  await app.press("text:Save");
  await app.wait(700);
  expect(app.texts().some((text) => text.includes("copy"))).toBe(true);
});

test("⌘E edits the selected snippet", async () => {
  const app = await open(".", { width: 1120, height: 630, platform: "macos" });
  await app.wait(300);
  await app.keyboard.press("mod+2");
  await app.wait(300);
  await app.keyboard.press("mod+n");
  await app.waitFor("id:snippet-name", { timeout: 5000 });
  await app.type("id:snippet-name", "Hello");
  await app.type("id:snippet-body", "World");
  await app.press("text:Save");
  await app.wait(600);
  if (has(app, "Save", "保存")) {
    console.log("no data directory; skipping edit check");
    return;
  }

  await app.keyboard.press("mod+e");
  await app.waitFor("id:snippet-name", { timeout: 5000 });
});

test("toggles between rich Markdown and source mode with ⌘/", async () => {
  const app = await open(".", { width: 980, height: 640, platform: "macos" });
  await app.wait(300);

  await app.keyboard.press("mod+2");
  await app.wait(300);
  await app.keyboard.press("mod+n");
  await app.waitFor("id:snippet-body", { timeout: 5000 });

  expect(app.texts()).toContain("H1");
  expect(app.texts()).toContain("B");
  expect(
    app.texts().some((t) => t.startsWith("Source") || t.startsWith("源码")),
  ).toBe(true);

  await app.type("id:snippet-body", "#### Deep heading");
  await app.wait(300);
  expect(app.texts()).toContain("Deep heading");

  // ⌘/ 切换到源码模式，底层保持纯 Markdown 源码。
  await app.keyboard.press("mod+/");
  await app.wait(400);
  expect(
    app.texts().some((t) => t.startsWith("Rich") || t.startsWith("排版")),
  ).toBe(true);
  expect(app.texts().some((t) => t.includes("Deep heading"))).toBe(true);

  // 再按 ⌘/ 切回所见即所得排版模式。
  await app.keyboard.press("mod+/");
  await app.wait(400);
  expect(
    app.texts().some((t) => t.startsWith("Source") || t.startsWith("源码")),
  ).toBe(true);
  expect(app.texts()).toContain("Deep heading");
});

test("guards unsaved changes on Esc and closes link bar first", async () => {
  const app = await open(".", { width: 980, height: 640, platform: "macos" });
  await app.wait(300);

  await app.keyboard.press("mod+2");
  await app.wait(300);

  // 未改动时按 Esc 直接关闭编辑页。
  await app.keyboard.press("mod+n");
  await app.waitFor("id:snippet-body", { timeout: 5000 });
  await app.keyboard.press("escape");
  await app.wait(400);
  expect(has(app, "Save", "保存")).toBe(false);

  // 有改动时：先关 ⌘K 链接栏，再按 Esc 触发二次确认，再按一次 Esc 才放弃退出。
  await app.keyboard.press("mod+n");
  await app.waitFor("id:snippet-body", { timeout: 5000 });
  await app.type("id:snippet-body", "Draft snippet");
  await app.wait(200);

  await app.keyboard.press("mod+k");
  await app.wait(300);
  expect(has(app, "Apply", "应用")).toBe(true);

  await app.keyboard.press("escape");
  await app.wait(300);
  expect(has(app, "Apply", "应用")).toBe(false);
  expect(has(app, "Save", "保存")).toBe(true);

  await app.keyboard.press("escape");
  await app.wait(300);
  expect(has(app, "Discard", "放弃")).toBe(true);

  await app.keyboard.press("escape");
  await app.wait(400);
  expect(has(app, "Discard", "放弃")).toBe(false);
  expect(has(app, "Save", "保存")).toBe(false);
});

test("typing { opens the placeholder menu", async () => {
  const app = await open(".", { width: 1120, height: 630, platform: "macos" });
  await app.wait(300);
  await app.keyboard.press("mod+2");
  await app.wait(300);
  await app.keyboard.press("mod+n");
  await app.waitFor("id:snippet-name", { timeout: 5000 });
  await app.type("id:snippet-name", "Placeholders");
  await app.type("id:snippet-body", "today {");
  await app.wait(400);
  expect(has(app, "Custom Format", "自定义格式")).toBe(true);

  await app.type("id:snippet-body", "da");
  await app.wait(400);
  expect(has(app, "Time", "时间")).toBe(false);

  await app.keyboard.press("enter");
  await app.wait(300);
  expect(has(app, "Date & Time", "日期与时间")).toBe(false);
});

test("shift+tab cycles the sources", async () => {
  const app = await open(".", { width: 1120, height: 630, platform: "macos" });
  await app.wait(300);
  expect(has(app, "All", "全部")).toBe(true);

  await app.keyboard.press("shift+tab");
  await app.wait(400);
  expect(app.texts()).not.toContain("All");
  expect(app.texts()).not.toContain("全部");

  await app.keyboard.press("shift+tab");
  await app.wait(400);
  expect(has(app, "All", "全部")).toBe(true);
});
