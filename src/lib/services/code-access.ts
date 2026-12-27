/**
 * What the person lets a Code task do in the project folder. NBX Code runs with nobody to ask,
 * so the answer is given before the task starts and goes with it.
 */
export const CODE_ACCESS_LEVELS = ["read", "edits", "commands"] as const;

export type CodeAccess = (typeof CODE_ACCESS_LEVELS)[number];

/** The `nibux exec` settings each answer stands for. */
export const CODE_ACCESS_SETTINGS = {
  read: { sandbox: "read-only", approve: "default" },
  edits: { sandbox: "project", approve: "edits" },
  commands: { sandbox: "project", approve: "free" },
} as const satisfies Record<CodeAccess, { sandbox: string; approve: string }>;

/** The question put to the person: the task, and the folder their answer is good for. */
export interface CodeAccessRequest {
  prompt: string;
  workingDir: string;
}

/** The person's answer, for the one folder it was given for. */
export interface CodeAccessGrant {
  access: CodeAccess;
  workingDir: string;
}
