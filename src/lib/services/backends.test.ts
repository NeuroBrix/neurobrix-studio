import { describe, expect, test } from "vitest";
import { backendBranch, executionBackend } from "./backends.js";

describe("Execution backends", () => {
  test("a stored setting names one entry in every spelling Studio has written", () => {
    expect(executionBackend("triton-sequential")?.flag).toBe("--triton-sequential");
    expect(executionBackend("triton_sequential")?.flag).toBe("--triton-sequential");
    expect(executionBackend("pytorch")?.id).toBe("compiled");
    expect(executionBackend("auto")?.flag).toBeNull();
    expect(executionBackend("other")).toBeUndefined();
  });

  test("auto takes the branch the installed engine has", () => {
    expect(backendBranch("triton_sequential")).toBe("triton");
    expect(backendBranch("sequential")).toBe("torch");
    expect(backendBranch("auto")).toBeNull();
    expect(backendBranch("auto", { triton: "0.8.0", torch: "2.9.0" })).toBe("triton");
    expect(backendBranch("auto", { triton: null, torch: "2.9.0" })).toBe("torch");
  });
});
