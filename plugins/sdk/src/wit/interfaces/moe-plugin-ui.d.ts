declare module 'moe:plugin/ui@0.1.0' {
  /**
   * Shows, replaces (same id) or, with none, removes a band.
   *
   * @throws {Error & { payload: string }} The error of the result, as the `payload` of the thrown error.
   */
  export function setBand(id: string, band: Band | undefined): void;
  /**
   * Shows, replaces (same id) or, with none, removes a sidebar panel.
   *
   * @throws {Error & { payload: string }} The error of the result, as the `payload` of the thrown error.
   */
  export function setPanel(id: string, panel: Panel | undefined): void;
  /**
   * # Variants
   * 
   * ## `"accent"`
   * 
   * ## `"red"`
   * 
   * ## `"amber"`
   * 
   * ## `"green"`
   * 
   * ## `"muted"`
   */
  export type Color = "accent" | "red" | "amber" | "green" | "muted";
  export interface Chip {
    label: string,
    on: boolean,
    action: string,
  }
  export interface Button {
    label: string,
    action: string,
  }
  export interface Metric {
    label: string,
    value: string,
    sub?: string,
  }
  export interface Notice {
    text: string,
    buttons: Array<Button>,
  }
  /**
   * A strip above the composer, like a Claude Code plugin's status band.
   */
  export interface Band {
    chips: Array<Chip>,
    buttons: Array<Button>,
    metrics: Array<Metric>,
    notice?: Notice,
  }
  export interface Item {
    text: string,
    color: Color,
    action?: string,
  }
  /**
   * A section in the sidebar.
   */
  export interface Panel {
    title: string,
    items: Array<Item>,
    action?: string,
  }
}
