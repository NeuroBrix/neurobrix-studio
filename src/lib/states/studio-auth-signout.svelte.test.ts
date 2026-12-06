import { beforeEach, describe, expect, test, vi } from "vitest";
import type { AuthStatus } from "#lib/services/studio.js";

const mockSignOutFromHub = vi.fn<() => Promise<AuthStatus>>();

vi.mock("#lib/services/studio.js", async (importOriginal) => {
  const actual = await importOriginal<typeof import("#lib/services/studio.js")>();
  return {
    ...actual,
    signOutFromHub: () => mockSignOutFromHub(),
  };
});

import { StudioState } from "./studio.svelte.js";

const SIGNED_IN: AuthStatus = {
  state: "signed_in",
  user: {
    id: "cmabc123",
    name: "Ada Lovelace",
    username: "ada",
    email: "ada@example.org",
    image: null,
    role: "USER",
    avatarUrl: null,
  },
};

describe("StudioState signOut failure handling", () => {
  beforeEach(() => {
    mockSignOutFromHub.mockReset();
  });

  test("records authError and keeps signed-in state when signOutFromHub rejects", async () => {
    const state = new StudioState();
    state.authStatus = SIGNED_IN;
    mockSignOutFromHub.mockRejectedValueOnce(new Error("Sign-out failed on Hub"));

    await expect(state.signOut()).resolves.toBeUndefined();

    expect(state.authError).toBe("Sign-out failed on Hub");
    expect(state.authStatus).toEqual(SIGNED_IN);

    mockSignOutFromHub.mockResolvedValueOnce({ state: "signed_out" });
    await state.signOut();

    expect(state.authError).toBeNull();
    expect(state.authStatus).toEqual({ state: "signed_out" });
  });
});
