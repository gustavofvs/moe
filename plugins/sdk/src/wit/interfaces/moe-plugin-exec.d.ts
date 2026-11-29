declare module 'moe:plugin/exec@0.1.0' {
  /**
   * Runs `command` (an absolute path, "~/" expanded) with `args` as its argv, no shell,
   * in `cwd` or the user's home. Killed after 120 s; each stream is cut at 1 MB.
   * Err only when it could not run; a non-zero exit is an `ok` with that code.
   *
   * @throws {Error & { payload: string }} The error of the result, as the `payload` of the thrown error.
   */
  export function run(command: string, args: Array<string>, cwd: string | undefined): Output;
  export interface Output {
    /**
     * Exit code; -1 when killed by a signal.
     */
    code: number,
    stdout: string,
    stderr: string,
  }
}
