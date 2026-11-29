import { expect, open, test } from "nsh/test";

// 机器语言可能是中文或英文：断言同时接受两种文案。
const has = (app: Awaited<ReturnType<typeof open>>, en: string, zh: string) =>
  app.texts().some((text) => text === en || text === zh);

test("shows the to-do actions", async () => {
  const app = await open(".", { width: 980, height: 640, platform: "macos" });
  await app.wait(300);

  await app.keyboard.press("mod+3");
  await app.wait(400);
  // 待办来源没有类型筛选条；历史里才有 All / 全部。
  expect(app.texts()).not.toContain("All");
  expect(app.texts()).not.toContain("全部");

  await app.press("id:actions-button");
  await app.wait(400);
  expect(has(app, "New To-do", "新建待办")).toBe(true);
  expect(has(app, "Copy as Rich Text", "复制为富文本")).toBe(true);
  expect(has(app, "Delete Completed", "删除已完成")).toBe(true);
  expect(has(app, "Clear All To-dos…", "清空待办…")).toBe(true);
});

// headless 没有数据目录，写不进 SQLite；和片段测试一样，只有在
// `nsh test --target macos`（会分配数据目录）里才验证写入。
test("adds a to-do and checks it off with Enter", async () => {
  const app = await open(".", { width: 980, height: 640, platform: "macos" });
  await app.wait(300);

  await app.keyboard.press("mod+3");
  await app.wait(400);

  const title = `Buy milk ${Date.now()}`;
  await app.keyboard.press("mod+n");
  await app.waitFor("id:todo-body", { timeout: 5000 });
  await app.type("id:todo-body", title);
  await app.keyboard.press("mod+s");
  await app.wait(600);
  if (has(app, "Save", "保存") || !app.texts().includes(title)) {
    console.log("no data directory; skipping the to-do write");
    return;
  }

  // 列表上的回车勾选当前条目。
  await app.keyboard.press("enter");
  await app.wait(600);
  expect(has(app, "Completed at", "完成于")).toBe(true);

  await app.keyboard.press("enter");
  await app.wait(600);
  expect(has(app, "Completed at", "完成于")).toBe(false);
});

test("toggles between rich Markdown and source mode with ⌘/", async () => {
  const app = await open(".", { width: 980, height: 640, platform: "macos" });
  await app.wait(300);

  await app.keyboard.press("mod+3");
  await app.wait(300);
  await app.keyboard.press("mod+n");
  await app.waitFor("id:todo-body", { timeout: 5000 });

  expect(app.texts()).toContain("H1");
  expect(app.texts()).toContain("B");
  expect(
    app.texts().some((t) => t.startsWith("Source") || t.startsWith("源码")),
  ).toBe(true);

  await app.type("id:todo-body", "#### Deep heading");
  await app.wait(300);
  // Markdown 输入规则将 `#### ` 即时渲染为标题，正文不含裸 `####`。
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

  await app.keyboard.press("mod+3");
  await app.wait(300);

  // 未改动时按 Esc 直接关闭编辑页。
  await app.keyboard.press("mod+n");
  await app.waitFor("id:todo-body", { timeout: 5000 });
  await app.keyboard.press("escape");
  await app.wait(400);
  expect(has(app, "Save", "保存")).toBe(false);

  // 有改动时：先关 ⌘K 链接栏，再按 Esc 触发二次确认，再按一次 Esc 才放弃退出。
  await app.keyboard.press("mod+n");
  await app.waitFor("id:todo-body", { timeout: 5000 });
  await app.type("id:todo-body", "Draft note");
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
