import * as v from "valibot";
import { type Attachment, type ModelCapabilities, modelCapabilitiesSchema } from "./studio.js";

interface Announced {
  modes?: string[];
  inputs?: Partial<ModelCapabilities["inputs"]>;
  controls?: Record<string, unknown>;
  defaults?: Record<string, unknown>;
}

/** What Studio reads when the engine announces a model of `family`; the rest is unsupported. */
export function announced(family: string, more: Announced = {}): ModelCapabilities {
  return v.parse(modelCapabilitiesSchema, {
    family,
    modes: { supported: more.modes ?? [] },
    inputs: {
      text: true,
      image: false,
      video: false,
      audio: false,
      referenceAudio: false,
      ...more.inputs,
    },
    controls: {
      negativePrompt: false,
      thinking: { supported: false },
      voices: { supported: false, items: [], cloning: false },
      ...more.controls,
    },
    defaults: more.defaults ?? {},
  });
}

export function sample(kind: Attachment["kind"], name: string): Attachment {
  return { kind, name, dataUrl: `data:${kind}/x;base64,${btoa(name)}` };
}
