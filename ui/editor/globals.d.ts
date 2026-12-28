// Types for the editor's globals, so `tsc` can check editor.js and mock.js (// @ts-check).
// Not shipped: page.rs inlines only the .css/.html/.js files.

/** Design-system controls from bundle.js (copied unchanged, so not type-checked itself). */
declare const Schachtel: any;

/** One host → page message, e.g. `{t: "params", list}` or `{t: "levels", db}`. */
interface SchachtelMsg {
  t: string;
  [key: string]: any;
}

interface Window {
  /** Page → host (wry's IPC in the plugin, mock.js in the browser). */
  ipc?: { postMessage(json: string): void };
  /** Host → page bridge plus a few helpers the e2e checks use. */
  schachtel: {
    receive(m: SchachtelMsg): void;
    receiveBatch(list: SchachtelMsg[]): void;
    param(id: string): any;
    [key: string]: any;
  };
  /** Test hook: a copy of frame `i` in the open wavetable editor. */
  schachtelWte?: (i: number) => number[] | null;
  // Browser mock only (mock.js, e2e.mjs).
  SCHACHTEL_MOCK_PARAMS: any[];
  SCHACHTEL_MOCK_LOG: SchachtelMsg[];
  SCHACHTEL_MOCK_ROUTES: () => any[];
  SCHACHTEL_MOCK_METERS_ON: () => boolean;
  SCHACHTEL_MOCK_PRESETS?: SchachtelMsg[];
  SCHACHTEL_MOCK_THEME?: string;
  SCHACHTEL_MOCK_MOD_META?: Record<string, any>;
  SCHACHTEL_MOCK_DROP?: any[];
  SCHACHTEL_MOCK_DROP_ERROR?: string;
}
