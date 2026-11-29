declare module 'moe:plugin/mcp@0.1.0' {
  /**
   * @throws {Error & { payload: string }} The error of the result, as the `payload` of the thrown error.
   */
  export function register(server: Server): void;
  /**
   * One tool call on a stdio MCP server: starts it, calls, stops it. Returns the text result.
   *
   * @throws {Error & { payload: string }} The error of the result, as the `payload` of the thrown error.
   */
  export function call(command: string, args: Array<string>, tool: string, argumentsJson: string): string;
  /**
   * A stdio MCP server handed to every new agent session.
   */
  export interface Server {
    name: string,
    command: string,
    args: Array<string>,
    env: Array<[string, string]>,
  }
}
