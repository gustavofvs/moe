declare module 'moe:plugin/i18n@0.1.0' {
  /**
   * Registers Fluent (.ftl) source for a locale tag (e.g. "en", "pt-BR").
   * Files in a plugin's `locales/*.ftl` folder are also loaded automatically.
   *
   * @throws {Error & { payload: string }} The error of the result, as the `payload` of the thrown error.
   */
  export function addFtl(lang: string, source: string): void;
  /**
   * Formats a Fluent message (or `msg.attr`) in Moe's active UI language,
   * falling back to "en", then any loaded locale, then the id itself.
   */
  export function t(id: string, args: Array<Arg>): string;
  /**
   * Whether a Fluent message (or `msg.attr`) exists in the active or fallback locale.
   */
  export function has(id: string): boolean;
  export type ArgValue = ArgValueStr | ArgValueNum;
  export interface ArgValueStr {
    tag: 'str',
    val: string,
  }
  export interface ArgValueNum {
    tag: 'num',
    val: number,
  }
  export interface Arg {
    name: string,
    value: ArgValue,
  }
}
