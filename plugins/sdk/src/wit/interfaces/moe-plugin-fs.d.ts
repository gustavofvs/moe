declare module 'moe:plugin/fs@0.1.0' {
  /**
   * None when the file does not exist.
   *
   * @throws {Error & { payload: string }} The error of the result, as the `payload` of the thrown error.
   */
  export function readText(path: string): string | undefined;
  /**
   * @throws {Error & { payload: string }} The error of the result, as the `payload` of the thrown error.
   */
  export function exists(path: string): boolean;
}
