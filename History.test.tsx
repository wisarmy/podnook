import { expect, open, test } from "nsh/test";

// Seeded end-to-end tests (run via `./scripts/test-seeded.sh` with PODNOOK_DATA_DIR).
// Under bare `nsh test` (no data directory), these skip cleanly.

test("searches and filters seeded clipboard history in the virtualized list", async () => {
  const app = await open(".", { width: 1120, height: 630, platform: "macos" });
  await app.wait(400);
  if (!app.texts().includes("A pod for everything you keep.")) {
    console.log("no seeded clips; skipping");
    return;
  }

  expect(app.texts()).toContain("Pinned");
  expect(app.texts()).toContain("Today");
  expect(app.texts()).toContain("8");

  await app.type("id:main-search", "Freeform");
  await app.wait(300);
  expect(app.texts()).toContain("1 / 8");
  expect(
    app.texts().some((text) => text.includes("Local-first: clipboard history")),
  ).toBe(true);

  await app.type("id:main-search", "_nonexistent_token");
  await app.wait(300);
  expect(app.texts()).toContain("0 / 8");
  expect(app.texts()).toContain("No matching items");
});

test("pins and deletes history entries through keyboard shortcuts", async () => {
  const app = await open(".", { width: 1120, height: 630, platform: "macos" });
  await app.wait(400);
  if (!app.texts().includes("A pod for everything you keep.")) {
    console.log("no seeded clips; skipping");
    return;
  }

  await app.keyboard.press("shift+mod+p");
  await app.wait(350);
  expect(app.texts()).toContain("Pinned");

  await app.keyboard.press("ctrl+x");
  await app.wait(400);
  expect(
    app.texts().includes("7") || app.texts().some((t) => t.endsWith("/ 7")),
  ).toBe(true);
});
