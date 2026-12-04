import { expect, test } from "vitest";
import { render } from "vitest-browser-svelte";
import type { HubUser } from "#lib/services/studio.js";
import AccountAvatar from "./account-avatar.svelte";

const user = (over: Partial<HubUser> = {}): HubUser => ({
  id: "cmabc123",
  name: "Ada Lovelace",
  username: null,
  email: "ada@example.org",
  image: "https://lh3.googleusercontent.com/a/photo",
  role: "USER",
  avatarUrl: null,
  ...over,
});

// A 1x1 PNG: a picture the hub has.
const PICTURE =
  "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==";

test("shows the hub's picture when the account has one", async () => {
  const screen = await render(AccountAvatar, { user: user({ avatarUrl: PICTURE }) });
  const img = screen.getByRole("img", { name: "Ada Lovelace" });
  await expect.element(img).toBeVisible();
  await expect.element(img).toHaveAttribute("src", PICTURE);
});

test("an account with no picture shows its initials on a coloured disc, never an empty circle", async () => {
  const screen = await render(AccountAvatar, { user: user({ avatarUrl: null }) });
  const disc = screen.getByTestId("account-initials");
  await expect.element(disc).toHaveTextContent("AL");
  const colour = getComputedStyle(disc.element()).backgroundColor;
  expect(colour).not.toBe("rgba(0, 0, 0, 0)");
  expect(colour).not.toBe("rgb(0, 0, 0)");
});

test("a picture that fails to load falls back to the initials", async () => {
  const screen = await render(AccountAvatar, {
    user: user({ avatarUrl: "https://neurobrix.org/api/avatar/does-not-exist.invalid" }),
  });
  await expect.element(screen.getByTestId("account-initials")).toHaveTextContent("AL");
});

test("the provider's picture URL is never loaded (only the hub's own copy)", async () => {
  const screen = await render(AccountAvatar, { user: user({ avatarUrl: null }) });
  expect(screen.container.querySelector("img")).toBeNull();
});

test("initials come from the name, else the username, else the email", async () => {
  const one = await render(AccountAvatar, {
    user: user({ name: null, username: "grace", email: null }),
  });
  await expect.element(one.getByTestId("account-initials")).toHaveTextContent("G");
  await one.unmount();
  const two = await render(AccountAvatar, {
    user: user({ name: null, username: null, email: "linus@x.org" }),
  });
  await expect.element(two.getByTestId("account-initials")).toHaveTextContent("L");
});
