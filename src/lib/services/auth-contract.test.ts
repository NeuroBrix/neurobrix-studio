import { beforeEach, expect, test, vi } from "vitest";
import {
  accountInitials,
  authStatusSchema,
  getAuthStatus,
  hubUserSchema,
  safeAvatarUrl,
  signInWithHub,
  signOutFromHub,
} from "./studio.js";

const native = vi.hoisted(() => ({ isTauri: vi.fn(), invoke: vi.fn() }));
vi.mock("@tauri-apps/api/core", () => ({
  Channel: class {},
  isTauri: native.isTauri,
  invoke: native.invoke,
}));

beforeEach(() => {
  native.isTauri.mockReset().mockReturnValue(true);
  native.invoke.mockReset();
});

test("hubUserSchema and authStatusSchema accept string, null, or omitted avatarUrl", async () => {
  const withUrl = {
    state: "signed_in",
    user: {
      id: "cmabc123",
      name: "Ada Lovelace",
      username: "ada",
      email: "ada@example.org",
      image: "https://lh3.googleusercontent.com/a/photo",
      role: "USER",
      avatarUrl: "https://neurobrix.org/api/avatar/cmabc123?v=3",
    },
  };
  native.invoke.mockResolvedValueOnce(withUrl);
  await expect(getAuthStatus()).resolves.toEqual(withUrl);

  const withNull = {
    state: "signed_in",
    user: {
      id: "cmabc123",
      name: null,
      username: null,
      email: null,
      image: null,
      role: "USER",
      avatarUrl: null,
    },
  };
  native.invoke.mockResolvedValueOnce(withNull);
  await expect(signInWithHub("login")).resolves.toEqual(withNull);

  const withoutAvatar = {
    state: "signed_in",
    user: {
      id: "cmabc123",
      role: "USER",
    },
  };
  native.invoke.mockResolvedValueOnce(withoutAvatar);
  await expect(getAuthStatus()).resolves.toEqual(withoutAvatar);

  native.invoke.mockResolvedValueOnce({ state: "signed_out" });
  await expect(signOutFromHub()).resolves.toEqual({ state: "signed_out" });
});

test("authStatusSchema and hubUserSchema reject malformed auth payloads", async () => {
  expect(() => authStatusSchema && hubUserSchema).not.toThrow();

  native.invoke.mockResolvedValueOnce({
    state: "signed_in",
    user: {
      id: "cmabc123",
      role: "USER",
      avatarUrl: 42,
    },
  });
  await expect(getAuthStatus()).rejects.toThrow(/auth status/i);

  native.invoke.mockResolvedValueOnce({ state: "unknown" });
  await expect(signInWithHub("login")).rejects.toThrow(/auth status/i);
});

test("safeAvatarUrl accepts configured Hub origin and validated base64 image data URIs", () => {
  expect(safeAvatarUrl("  https://neurobrix.org/api/avatar/u1?v=9  ")).toBe(
    "https://neurobrix.org/api/avatar/u1?v=9",
  );
  expect(safeAvatarUrl("http://127.0.0.1:4100/api/avatar/u1?v=1", "http://127.0.0.1:4100")).toBe(
    "http://127.0.0.1:4100/api/avatar/u1?v=1",
  );
  expect(safeAvatarUrl("data:image/png;base64,iVBORw0KGgo=")).toBe(
    "data:image/png;base64,iVBORw0KGgo=",
  );

  for (const untrusted of [
    null,
    undefined,
    "",
    "   ",
    "/api/avatar/u1",
    "javascript:alert(1)",
    "data:text/html,<script>alert(1)</script>",
    "data:image/svg+xml;base64,PHN2Zz4=",
    "file:///etc/passwd",
    "https://lh3.googleusercontent.com/a/photo.jpg",
    "https://pbs.twimg.com/profile_images/1/avatar.jpg",
    "https://evil.example/avatar.png",
    "https://neurobrix.org.evil.example/api/avatar/u1",
    "https://user@neurobrix.org/api/avatar/u1",
    "https://user:pass@neurobrix.org/api/avatar/u1",
    "http://neurobrix.org/api/avatar/u1",
    "http://127.0.0.1:4100/api/avatar/u1",
  ]) {
    expect(safeAvatarUrl(untrusted)).toBeNull();
  }

  expect(safeAvatarUrl("http://127.0.0.1:4200/api/avatar/u1", "http://127.0.0.1:4100")).toBeNull();
  expect(safeAvatarUrl("https://127.0.0.1:4100/api/avatar/u1", "http://127.0.0.1:4100")).toBeNull();
});

test("accountInitials computes deterministic initials from name, username, or email", () => {
  expect(accountInitials({ name: "Ada Lovelace", username: "ada", email: "a@x.org" })).toBe("AL");
  expect(
    accountInitials({ name: "  Grace   Brewster  Hopper ", username: null, email: null }),
  ).toBe("GB");
  expect(accountInitials({ name: "𐐀 Lovelace", username: null, email: null })).toBe("𐐀L");
  expect(accountInitials({ name: null, username: "𐐨ada", email: null })).toBe("𐐀");
  expect(accountInitials({ name: null, username: "grace", email: "g@x.org" })).toBe("G");
  expect(accountInitials({ name: "   ", username: null, email: "linus@x.org" })).toBe("L");
  expect(accountInitials({ name: null, username: null, email: null })).toBe("?");
});
