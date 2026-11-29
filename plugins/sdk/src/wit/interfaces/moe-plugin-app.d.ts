declare module 'moe:plugin/app@0.1.0' {
  /**
   * UI language: "en" or "pt-BR". Always allowed.
   */
  export function lang(): string;
  /**
   * The user's home folder. Always allowed.
   */
  export function home(): string;
  /**
   * Sends a message to a session as its next user turn. Permission: "send".
   *
   * @throws {Error & { payload: string }} The error of the result, as the `payload` of the thrown error.
   */
  export function send(session: bigint, text: string): void;
  /**
   * Puts text on the clipboard. Permission: "copy".
   *
   * @throws {Error & { payload: string }} The error of the result, as the `payload` of the thrown error.
   */
  export function copy(text: string): void;
  /**
   * Opens a file or app with macOS. Permission: "open:<path prefix>".
   *
   * @throws {Error & { payload: string }} The error of the result, as the `payload` of the thrown error.
   */
  export function open(path: string): void;
}
