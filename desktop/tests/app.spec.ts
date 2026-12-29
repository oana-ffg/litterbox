import { expect, test } from "@playwright/test";
import type { Plan, Problem } from "../src/lib/api";
import { archived, calls, change, overview, trash, useDemo, wins } from "./demo";

test("shows what uses the space and explains it", async ({ page }, info) => {
  await useDemo(page);
  await expect(page.getByRole("heading", { name: "Macintosh HD" })).toBeVisible();
  await expect(page.getByText("nearly full in about 23 days")).toBeVisible();
  await page.getByRole("button", { name: /^Codex/ }).click();
  await page.getByRole("button", { name: /Conversation transcripts/ }).click();
  await expect(page.getByText("The full log of every Codex conversation.")).toBeVisible();
  await page.screenshot({ path: info.outputPath("overview.png") });
  await page.getByRole("button", { name: "Ask an agent" }).last().click();
  await expect(page.getByText("Question copied")).toBeVisible();
  expect(await calls(page, "ask")).toEqual([{ path: "/Users/sam/.codex/sessions" }]);
  await page.getByRole("button", { name: "See what is inside" }).click();
  await expect(page.getByText("Two huge threads")).toBeVisible();
  await page.screenshot({ path: info.outputPath("browse.png") });
});

test("ticks only what is safe and free to clear, and asks before clearing", async ({
  page,
}, info) => {
  await useDemo(page);
  await page.getByRole("button", { name: /^Clean up/ }).click();
  await expect(page.getByLabel("Code projects: Rust build output").first()).toBeChecked();
  await expect(page.getByLabel("Google Chrome: Browser cache")).toBeDisabled();
  await expect(page.getByLabel("Codex: Archived conversations")).not.toBeChecked();
  await expect(page.getByLabel("Trash on Macintosh HD: Today")).not.toBeChecked();
  await page.screenshot({ path: info.outputPath("clean.png"), fullPage: true });

  await page.getByLabel("Trash on Macintosh HD: Last 30 days").check();
  await page.getByLabel("Codex: Archived conversations").check();
  await page.getByRole("button", { name: "Clear…" }).click();
  const dialog = page.getByRole("dialog");
  await expect(dialog).toContainText("82.3 GB in 6 folders moves to the Trash");
  await expect(dialog).toContainText("8.3 GB in the Trash (1 item)");
  await page.screenshot({ path: info.outputPath("confirm.png") });
  expect(await calls(page, "clear")).toEqual([]);
  await dialog.getByRole("button", { name: "Delete 8.3 GB for good" }).click();
  await expect(page.getByText("Moved 31.2 GB to the Trash.")).toBeVisible();
  const [{ plans }] = (await calls(page, "clear")) as { plans: Plan[] }[];
  const expected = wins.filter((win) => win.suggested && !win.blocked).map((win) => win.path);
  const paths = plans.flatMap((plan) => plan.items.map((item) => item.path));
  expect(paths.sort()).toEqual([...expected, "/Users/sam/.codex/archived_sessions"].sort());
  expect(plans[0].trash.map((item) => item.path)).toEqual(["/Users/sam/.Trash/old-build"]);
});

test("clears one drive at a time, starting with the internal one", async ({ page }, info) => {
  await useDemo(page);
  await page.getByRole("button", { name: /^Clean up/ }).click();
  await expect(page.getByRole("heading", { name: "Clean up Macintosh HD" })).toBeVisible();
  await expect(page.getByText("84.0 GB", { exact: true })).toBeHidden();
  await page.getByLabel("Trash on Macintosh HD: Today").check();

  await page.getByRole("button", { name: /^Archive/ }).click();
  await expect(page.getByRole("heading", { name: "Clean up Archive" })).toBeVisible();
  await expect(page.getByLabel("npm: Download cache")).toBeHidden();
  await expect(page.getByText("Nothing in it.")).toBeVisible();
  await page.screenshot({ path: info.outputPath("other-drive.png") });
  await page.getByRole("button", { name: "Clear…" }).click();
  await page.getByRole("button", { name: "Move 84.0 GB to the Trash" }).click();
  const { path, rule, identity, recent } = archived;
  expect(await calls(page, "clear")).toEqual([
    {
      plans: [{ mount: "/Volumes/Archive", items: [{ path, rule, identity, recent }], trash: [] }],
    },
  ]);

  await page.getByRole("button", { name: /^Macintosh HD/ }).click();
  await expect(page.getByLabel("npm: Download cache")).toBeChecked();
  await expect(page.getByLabel("Trash on Macintosh HD: Today")).toBeChecked();
});

test("takes a question back when its drive is gone", async ({ page }) => {
  const dialog = page.getByRole("dialog");
  const [startup, archive] = overview.drives;
  await useDemo(page);
  await page.getByRole("button", { name: /^Clean up/ }).click();
  const ask = async () => {
    await page.getByRole("button", { name: /^Archive/ }).click();
    await page.getByRole("button", { name: "Clear…" }).click();
    await expect(dialog).toBeVisible();
  };
  await ask();
  // Free space is measured every minute, and that changes nothing here.
  await change(page, { overview: structuredClone(overview) }, "space");
  await expect(dialog).toBeVisible();

  // Another drive under the same name.
  const work = { ...archive, id: "work" };
  const other = { ...archived, path: "/Volumes/Archive/work/target", identity: "disk:work" };
  const news = { overview: { ...overview, drives: [startup, work] }, wins: [...wins, other] };
  await change(page, news, "space");
  await expect(dialog).toBeHidden();
  await page.getByRole("button", { name: /^Code projects/ }).click();
  await expect(page.getByText(other.path)).toBeVisible();

  // Gone, while a copy with the same identity stays.
  const copy = { ...archive, id: startup.id };
  await change(page, {
    overview: { ...overview, drives: [startup, copy] },
    wins: [...wins, archived],
  });
  await page.getByLabel("Code projects: Rust build output").check();
  await ask();
  await change(page, { overview: { ...overview, drives: [startup] } }, "space");
  await expect(page.getByRole("heading", { name: "Clean up Macintosh HD" })).toBeVisible();
  await expect(dialog).toBeHidden();
  expect(await calls(page, "clear")).toEqual([]);
});

test("empties or puts back what it just cleared, and nothing else", async ({ page }, info) => {
  await useDemo(page);
  await page.getByRole("button", { name: /^Clean up/ }).click();
  const moved = {
    mount: "/",
    items: [],
    trash: [{ path: "/Users/sam/.Trash/target", identity: "trash:target" }],
  };
  const dialog = page.getByRole("dialog");
  const clear = async () => {
    await page.getByRole("button", { name: "Clear…" }).click();
    await dialog.getByRole("button", { name: /^Move .* to the Trash$/ }).click();
  };
  await clear();
  await page.screenshot({ path: info.outputPath("cleared.png") });
  await page.getByRole("button", { name: "Put back", exact: true }).click();
  await expect(page.getByText("Put back 1 thing.")).toBeVisible();
  expect(await calls(page, "put_back")).toEqual([{ plans: [moved] }]);

  await page.getByLabel("Code projects: Rust build output").first().check();
  await clear();
  // The result waits while somebody looks at another page.
  await page.getByRole("button", { name: "Overview" }).click();
  await page.getByRole("button", { name: /^Clean up/ }).click();
  await page.getByRole("button", { name: "Empty these now…" }).click();
  await dialog.getByRole("button", { name: "Delete 31.2 GB for good" }).click();
  await expect.poll(async () => (await calls(page, "clear")).at(-1)).toEqual({ plans: [moved] });

  await page.getByRole("button", { name: /^Today/ }).click();
  await page.getByRole("button", { name: "Put back export" }).click();
  expect(((await calls(page, "put_back")).at(-1) as { plans: Plan[] }).plans[0].trash).toEqual([
    { path: "/Users/sam/.Trash/export", identity: "trash:export" },
  ]);
  await page.getByRole("button", { name: /250 items/ }).click();
  await expect(page.getByRole("button", { name: "Put back note-249" })).toBeHidden();
  await page.getByRole("button", { name: "Show more (50 smaller items)" }).click();
  await expect(page.getByRole("button", { name: "Put back note-249" })).toBeVisible();
});

test("forgets a tick when the folder is no longer what was ticked", async ({ page }) => {
  await useDemo(page);
  await page.getByRole("button", { name: /^Clean up/ }).click();
  const cache = page.getByLabel("npm: Download cache");
  await expect(cache).toBeChecked();
  const same = wins.map((win) => ({ ...win, freeable: win.freeable / 2 }));
  await change(page, { wins: same });
  await expect(page.getByText("3.0 GB", { exact: true })).toBeVisible();
  await expect(cache).toBeChecked();
  for (const news of [{ identity: "new" }, { recent: true }]) {
    await change(page, { wins });
    await cache.check();
    const changed = wins.map((win) => (win.owner === "npm" ? { ...win, ...news } : win));
    await change(page, { wins: changed });
    await expect(cache).not.toBeChecked();
  }
});

test("does not carry a tick over to a copy of the drive", async ({ page }) => {
  const mount = "/Volumes/Archive";
  await useDemo(page, "main", {
    wins: [...wins, ...wins.map((win) => ({ ...win, mount }))],
    trash: [trash[0], { ...trash[0], mount, name: "Archive" }],
  });
  await page.getByRole("button", { name: /^Clean up/ }).click();
  await page.getByLabel("Trash on Macintosh HD: Today").check();
  await page.getByLabel("Codex: Archived conversations").check();
  await page.getByRole("button", { name: /^Archive/ }).click();
  await expect(page.getByLabel("npm: Download cache")).toBeChecked();
  await expect(page.getByLabel("Codex: Archived conversations")).not.toBeChecked();
  await expect(page.getByLabel("Trash on Archive: Today")).not.toBeChecked();
});

test("ignores an old answer that comes late", async ({ page }) => {
  await useDemo(page);
  await page.getByRole("button", { name: /^Clean up/ }).click();
  await expect(page.getByLabel("npm: Download cache")).toBeVisible();
  await change(page, { wins: { late: [] } });
  await change(page, { wins: wins.filter((win) => win.owner !== "npm") });
  await expect(page.getByLabel("npm: Download cache")).toBeHidden();
  await page.waitForTimeout(400);
  await expect(page.getByLabel("uv (Python): Package cache")).toBeVisible();
});

test("shows only what an agent picked", async ({ page }) => {
  const select = ["/Users/sam/.npm/_cacache", "/Users/sam/Library/Caches/Google/Chrome"];
  await useDemo(page, "main", { take_request: { select, browse: null } });
  await expect(page.getByText("An agent picked these for you.")).toBeVisible();
  await expect(page.getByLabel("npm: Download cache")).toBeChecked();
  await expect(page.getByLabel("Code projects: Rust build output").first()).not.toBeChecked();
  await expect(page.getByText("These are in use or cannot be cleared here:")).toBeVisible();
});

test("shows the drive an agent picked from, and names the others", async ({ page }) => {
  const select = [archived.path, "/Users/sam/.npm/_cacache"];
  await useDemo(page, "main", { take_request: { select, browse: null } });
  await expect(page.getByRole("heading", { name: "Clean up Archive" })).toBeVisible();
  await expect(page.getByLabel("Code projects: Rust build output")).toBeChecked();
  await expect(page.getByText("It also picked things on Macintosh HD.")).toBeVisible();
  await page.getByRole("button", { name: /^Macintosh HD/ }).click();
  await expect(page.getByLabel("npm: Download cache")).toBeChecked();
  await expect(page.getByLabel("Code projects: Rust build output").first()).not.toBeChecked();
});

test("shows failures", async ({ page }) => {
  await useDemo(page, "main", { report: { fails: "The scan file is damaged" } });
  await expect(page.getByRole("alert")).toContainText("The scan file is damaged");
});

test("shows changes and saves settings", async ({ page }, info) => {
  await useDemo(page);
  await page.getByRole("button", { name: "What changed" }).click();
  await expect(page.getByText("+11.2 GB")).toBeVisible();
  await page.screenshot({ path: info.outputPath("changes.png") });
  await page.getByRole("button", { name: "Settings" }).click();
  await page.getByLabel("GitHub Copilot app").check();
  expect(await calls(page, "change_settings")).toEqual([{ changes: { ask_with: "copilot" } }]);
  await page.screenshot({ path: info.outputPath("settings.png") });
});

test("fits the panel to its contents", async ({ page }, info) => {
  await page.setViewportSize({ width: 340, height: 420 });
  await useDemo(page, "panel");
  await expect(page.getByText("88.0 GB free")).toBeVisible();
  await expect(page.locator(".drive").first()).toContainText("60.5 GB");
  await expect(page.locator(".drive").last()).toContainText("84.0 GB");
  await expect
    .poll(async () => (await calls(page, "resize_panel")).at(-1))
    .toEqual({
      height: await page.locator(".panel").evaluate((panel) => (panel as HTMLElement).offsetHeight),
    });
  await page.screenshot({ path: info.outputPath("panel.png") });
});

test("reports a problem, and sends only what it shows", async ({ page }, info) => {
  await useDemo(page, "main", { send_report: { fails: "The report service is busy." } });
  await page.getByRole("button", { name: "Report a problem" }).click();
  const contents = page.getByRole("region", { name: "This is all that is sent" });
  await expect(contents).toHaveText("LitterBox 0.2.0 on macOS 27.2 (aarch64)");
  await expect(page.getByLabel("Add diagnostics")).not.toBeChecked();
  const send = page.getByRole("button", { name: "Send", exact: true });
  await expect(send).toBeDisabled();
  await page.getByLabel("What happened").fill("The numbers are wrong.");
  await expect(contents).not.toContainText("Drive");
  await send.click();
  await expect(page.getByRole("alert")).toContainText("The report service is busy.");
  await send.click();
  await expect(send).toBeEnabled();
  await page.getByLabel("Your email").fill("sam@example.com");
  await page.getByLabel("Add diagnostics").check();
  await expect(contents).toContainText("Drive (Startup): 88 GB of 494 GB free");
  await expect(contents).toContainText("sam@example.com");
  await page.getByRole("button", { name: "Copy the report and open GitHub" }).click();
  expect(await calls(page, "copy_text")).toEqual([
    { text: "LitterBox 0.2.0 on macOS 27.2 (aarch64)\n\nThe numbers are wrong." },
  ]);
  await page.screenshot({ path: info.outputPath("report.png") });
  await change(page, { send_report: null });
  await send.click();
  await expect(page.getByText("Your report was sent")).toBeVisible();
  const reports = (await calls(page, "send_report")) as { report: Problem }[];
  const [first, again, last] = reports.map(({ report }) => report);
  expect(first).toMatchObject({ reply_to: "", diagnostics: null });
  expect(again).toEqual(first);
  expect(last.id).not.toBe(first.id);
  expect(last.diagnostics).toContain("Drive (Startup)");
});

test("offers a new version and says when it cannot look for one", async ({ page }) => {
  await useDemo(page);
  await page.getByRole("button", { name: "Settings" }).click();
  await expect(page.getByText("is the newest version, checked 2 hours ago")).toBeVisible();
  await page.getByRole("button", { name: "Check for updates" }).click();
  expect(await calls(page, "check_for_update")).toHaveLength(1);
  const app = { ...overview.app, checked: { at: 0, error: "Cannot reach GitHub" } };
  await change(page, { overview: { ...overview, app } });
  await expect(page.getByText("Cannot reach GitHub")).toBeVisible();
  await change(page, { overview: { ...overview, app: { ...app, update: "0.3.0" } } });
  await expect(page.getByRole("button", { name: "Settings Update ready" })).toBeVisible();
  await change(page, { install_update: { fails: "Cannot download it" } });
  await page.getByRole("button", { name: "Update and restart" }).click();
  await expect(page.getByRole("alert")).toContainText("Cannot download it");
  expect(await calls(page, "install_update")).toHaveLength(1);
  // A window can also open during the installation.
  const installing = { ...overview, app: { ...app, update: "0.3.0", installing: true } };
  await change(page, { overview: installing });
  await expect(page.getByRole("button", { name: "Installing…" })).toBeDisabled();
});

test("takes no reports while the app updates", async ({ page }) => {
  // The window may not know about the update yet, but the app does.
  await useDemo(page, "main", {
    overview: { fails: "Cannot list the drives" },
    report_details: { fails: "LitterBox is updating" },
  });
  await page.getByRole("button", { name: "Report a problem…" }).click();
  const form = page.getByRole("dialog");
  await expect(form.getByRole("alert")).toContainText("LitterBox is updating");
  await form.getByLabel("What happened").fill("The numbers are wrong.");
  await expect(form.getByRole("button", { name: "Send" })).toBeDisabled();
});
