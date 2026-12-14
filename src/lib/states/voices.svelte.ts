import { listVoices, type VoiceList } from "#lib/services/speech.js";

type VoiceReader = (baseUrl: string) => Promise<VoiceList | null>;

/**
 * The served speech model's voice list and the person's choice.
 *
 * One identity is one (base URL, model) pair: a new identity clears the previous list and
 * choice so they never appear to belong to another model. The list's `default` is
 * preselected; when it names none and the list is not empty, the person chooses
 * (`choiceRequired`) before a send. Only the latest read commits its result.
 */
export class VoiceSelection {
  /** `undefined`: not read for this model yet. `null`: the model offers no voice list. */
  list = $state.raw<VoiceList | null | undefined>(undefined);
  selected = $state<string | null>(null);
  isLoading = $state(false);
  error = $state<string | null>(null);
  /** The model the list (or the read in progress) belongs to. */
  model = $state<string | null>(null);

  #baseUrl: string | null = null;
  #sequence = 0;
  #pending: Promise<void> | null = null;

  constructor(private readonly read: VoiceReader = listVoices) {}

  /** The model lists voices the person can pick from. */
  get offersVoices(): boolean {
    return (this.list?.data.length ?? 0) > 0;
  }

  /** Several voices, no default, nothing chosen yet: a send waits for a choice. */
  get choiceRequired(): boolean {
    return this.offersVoices && this.selected === null;
  }

  /** Read the voices of `model` served at `baseUrl`, once per identity (a failed read retries). */
  load(baseUrl: string, model: string): Promise<void> {
    const sameIdentity = this.#baseUrl === baseUrl && this.model === model;
    if (sameIdentity && this.#pending) return this.#pending;
    if (sameIdentity && this.list !== undefined && this.error === null) return Promise.resolve();
    if (!sameIdentity) this.#clear(baseUrl, model);
    return this.#start();
  }

  /** Read the current identity's voices again, keeping the list and choice meanwhile. */
  reload(): Promise<void> {
    if (this.#baseUrl === null || this.model === null) return Promise.resolve();
    return this.#start();
  }

  select(voiceId: string): void {
    if (this.list?.data.some((voice) => voice.id === voiceId)) this.selected = voiceId;
  }

  /** Forget the list, the choice and any read in progress. */
  reset(): void {
    this.#clear(null, null);
  }

  #clear(baseUrl: string | null, model: string | null): void {
    ++this.#sequence;
    this.#pending = null;
    this.#baseUrl = baseUrl;
    this.model = model;
    this.list = undefined;
    this.selected = null;
    this.isLoading = false;
    this.error = null;
  }

  #start(): Promise<void> {
    const sequence = ++this.#sequence;
    const baseUrl = this.#baseUrl as string;
    this.isLoading = true;
    this.error = null;
    const run = (async () => {
      try {
        const list = await this.read(baseUrl);
        if (sequence !== this.#sequence) return;
        const kept =
          this.selected !== null && list?.data.some((voice) => voice.id === this.selected);
        this.list = list;
        this.selected = kept ? this.selected : (list?.default ?? null);
      } catch (err: unknown) {
        if (sequence !== this.#sequence) return;
        this.error = err instanceof Error ? err.message : String(err);
      } finally {
        if (sequence === this.#sequence) {
          this.isLoading = false;
          this.#pending = null;
        }
      }
    })();
    this.#pending = run;
    return run;
  }
}
