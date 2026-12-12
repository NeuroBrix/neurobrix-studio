import { expect, test } from "vitest";
import { render } from "vitest-browser-svelte";
import { i18n } from "#lib/i18n/index.svelte.js";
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

const LOCAL_PICTURE = `${window.location.origin}/static/favicon.png`;

const DATA_URI_PICTURE =
  "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==";

test("shows the hub's picture or validated cached data URI when the account has a safe URL", async () => {
  const screen = await render(AccountAvatar, {
    user: user({ avatarUrl: LOCAL_PICTURE }),
    hubOrigin: window.location.origin,
  });
  const img = screen.getByRole("img", { name: /Ada Lovelace/ });
  await expect.element(img).toBeVisible();
  await expect.element(img).toHaveAttribute("src", LOCAL_PICTURE);
  await screen.unmount();

  const cachedScreen = await render(AccountAvatar, {
    user: user({ avatarUrl: DATA_URI_PICTURE }),
  });
  const cachedImg = cachedScreen.getByRole("img", { name: /Ada Lovelace/ });
  await expect.element(cachedImg).toBeVisible();
  await expect.element(cachedImg).toHaveAttribute("src", DATA_URI_PICTURE);
});

test("rejects untrusted schemes and third-party origins and shows initials instead of rendering an img", async () => {
  for (const badUrl of [
    "javascript:alert(1)",
    "data:image/svg+xml;base64,PHN2Zz4=",
    "data:text/html,<script>alert(1)</script>",
    "http://evil.example/avatar.png",
    "https://lh3.googleusercontent.com/a/photo.jpg",
    "https://evil.example/avatar.png",
  ]) {
    const screen = await render(AccountAvatar, { user: user({ avatarUrl: badUrl }) });
    expect(screen.container.querySelector("img")).toBeNull();
    await expect.element(screen.getByTestId("account-initials")).toHaveTextContent("AL");
    await screen.unmount();
  }
});

test("an account with no picture shows its initials on a coloured disc, never an empty circle", async () => {
  const screen = await render(AccountAvatar, { user: user({ avatarUrl: null }) });
  const disc = screen.getByTestId("account-initials");
  await expect.element(disc).toHaveTextContent("AL");
  const colour = getComputedStyle(disc.element()).backgroundColor;
  expect(colour).not.toBe("rgba(0, 0, 0, 0)");
  expect(colour).not.toBe("rgb(0, 0, 0)");
});

test("a picture that fails to load falls back to initials and retries when avatarUrl updates", async () => {
  const screen = await render(AccountAvatar, {
    user: user({ avatarUrl: `${window.location.origin}/missing-avatar-1601.png` }),
    hubOrigin: window.location.origin,
  });
  await expect.element(screen.getByTestId("account-initials")).toHaveTextContent("AL");
  expect(screen.container.querySelector("img")).toBeNull();

  await screen.rerender({
    user: user({ avatarUrl: LOCAL_PICTURE }),
    hubOrigin: window.location.origin,
  });
  const img = screen.getByRole("img", { name: /Ada Lovelace/ });
  await expect.element(img).toBeVisible();
  await expect.element(img).toHaveAttribute("src", LOCAL_PICTURE);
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

test("uses localized avatar alt label across all four locales when display name is absent", async () => {
  const nameless = user({ name: null, username: null, email: null, avatarUrl: LOCAL_PICTURE });
  const screen = await render(AccountAvatar, {
    user: nameless,
    hubOrigin: window.location.origin,
  });
  for (const [locale, expected] of [
    ["en", "Account avatar"],
    ["fr", "Avatar du compte"],
    ["es", "Avatar de la cuenta"],
    ["ar", "الصورة الرمزية للحساب"],
  ] as const) {
    i18n.setLocale(locale);
    await expect.element(screen.getByRole("img", { name: expected })).toBeVisible();
  }
  i18n.setLocale("en");
});
