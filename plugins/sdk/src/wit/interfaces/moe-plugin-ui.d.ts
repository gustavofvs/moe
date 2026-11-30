declare module 'moe:plugin/ui@0.1.0' {
  /**
   * Shows a notification, or updates in place the one this plugin already has under `id`.
   *
   * @throws {Error & { payload: string }} The error of the result, as the `payload` of the thrown error.
   */
  export function notify(id: string, n: Notification): void;
  /**
   * Removes this plugin's notification `id` (no error if it is gone).
   *
   * @throws {Error & { payload: string }} The error of the result, as the `payload` of the thrown error.
   */
  export function dismiss(id: string): void;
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
   * Shows, replaces (same id) or, with none, removes a dedicated plugin UI pane.
   *
   * @throws {Error & { payload: string }} The error of the result, as the `payload` of the thrown error.
   */
  export function setView(id: string, view: View | undefined): void;
  /**
   * Opens and focuses this plugin's view in the active session's side dock.
   *
   * @throws {Error & { payload: string }} The error of the result, as the `payload` of the thrown error.
   */
  export function openView(id: string): void;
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
  /**
   * # Variants
   * 
   * ## `"primary"`
   * 
   * ## `"secondary"`
   * 
   * ## `"danger"`
   * 
   * ## `"ghost"`
   */
  export type ButtonStyle = "primary" | "secondary" | "danger" | "ghost";
  export interface ViewButton {
    label: string,
    action: string,
    style: ButtonStyle,
    icon?: string,
    disabled: boolean,
  }
  export interface Badge {
    text: string,
    color: Color,
  }
  /**
   * A card/row in a list (environments, deployments, pods, items).
   */
  export interface Row {
    title: string,
    subtitle?: string,
    meta?: string,
    badge?: Badge,
    dot?: Color,
    selected: boolean,
    action?: string,
    actions: Array<ViewButton>,
  }
  /**
   * A compact stat card (version, status, replicas, deployed_at).
   */
  export interface Stat {
    label: string,
    value: string,
    sub?: string,
    color?: Color,
  }
  /**
   * A callout/banner (e.g. protected-env confirmation, status outcome, warning).
   */
  export interface Banner {
    title: string,
    detail?: string,
    color: Color,
    buttons: Array<ViewButton>,
  }
  /**
   * A key-value detail line.
   */
  export interface Kv {
    key: string,
    value: string,
    mono: boolean,
  }
  /**
   * Preformatted/monospace log or diff output.
   */
  export interface CodeBlock {
    title?: string,
    text: string,
  }
  /**
   * Centered empty or status state.
   */
  export interface EmptyState {
    icon?: string,
    title: string,
    body?: string,
    status?: string,
    actions: Array<ViewButton>,
  }
  export type Block = BlockChips | BlockBanner | BlockStats | BlockActions | BlockRows | BlockKvs | BlockCode | BlockText | BlockEmpty;
  export interface BlockChips {
    tag: 'chips',
    val: Array<Chip>,
  }
  export interface BlockBanner {
    tag: 'banner',
    val: Banner,
  }
  export interface BlockStats {
    tag: 'stats',
    val: Array<Stat>,
  }
  export interface BlockActions {
    tag: 'actions',
    val: Array<ViewButton>,
  }
  export interface BlockRows {
    tag: 'rows',
    val: Array<Row>,
  }
  export interface BlockKvs {
    tag: 'kvs',
    val: Array<Kv>,
  }
  export interface BlockCode {
    tag: 'code',
    val: CodeBlock,
  }
  export interface BlockText {
    tag: 'text',
    val: string,
  }
  export interface BlockEmpty {
    tag: 'empty',
    val: EmptyState,
  }
  export interface Section {
    title?: string,
    meta?: string,
    blocks: Array<Block>,
  }
  /**
   * A dedicated side-pane UI rendered by Moe for this plugin.
   */
  export interface View {
    title: string,
    subtitle?: string,
    /**
     * Phosphor icon name (e.g. "globe-simple", "lightning", "database").
     */
    icon?: string,
    badge?: Badge,
    headerActions: Array<ViewButton>,
    sections: Array<Section>,
  }
  /**
   * Progress of a notification.
   */
  export type Progress = ProgressNone | ProgressIndeterminate | ProgressFraction;
  export interface ProgressNone {
    tag: 'none',
  }
  export interface ProgressIndeterminate {
    tag: 'indeterminate',
  }
  export interface ProgressFraction {
    tag: 'fraction',
    val: number,
  }
  /**
   * A toast in the corner of the main window.
   */
  export interface Notification {
    title: string,
    body?: string,
    color: Color,
    progress: Progress,
    /**
     * Stays until dismissed; otherwise it fades after a few seconds (never while it has progress).
     */
    sticky: boolean,
    /**
     * Clicks come back through the `action` event.
     */
    buttons: Array<Button>,
  }
}
