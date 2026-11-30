declare module 'moe:plugin/types@0.1.0' {
  /**
   * What the orchestrator concluded at the end of a turn.
   * # Variants
   * 
   * ## `"done"`
   * 
   * ## `"fix-now"`
   * 
   * ## `"verify"`
   * 
   * ## `"next-step"`
   * 
   * ## `"resume"`
   * 
   * ## `"loop"`
   * 
   * ## `"round-limit"`
   * 
   * ## `"cancelled"`
   * 
   * ## `"refused"`
   * 
   * ## `"off"`
   */
  export type Decision = "done" | "fix-now" | "verify" | "next-step" | "resume" | "loop" | "round-limit" | "cancelled" | "refused" | "off";
  export interface Usage {
    costUsd?: number,
    tokens: bigint,
    turns: number,
    agentSecs: bigint,
    /**
     * Context window use, 0.0–1.0.
     */
    context: number,
  }
  export interface Session {
    id: bigint,
    title: string,
    /**
     * Project folder name.
     */
    project: string,
    cwd: string,
    /**
     * claude, codex or agy.
     */
    agent: string,
    /**
     * "repo:branch" when the folder is a git checkout.
     */
    branch?: string,
    /**
     * The agent's own session id (ACP).
     */
    acpId?: string,
    usage: Usage,
    lastMessage?: string,
  }
  export interface TurnEnd {
    session: Session,
    decision: Decision,
    /**
     * The failing command for fix-now/loop, the step for next-step.
     */
    detail?: string,
  }
  export interface ActionEvent {
    /**
     * The `action` of the clicked chip, button, panel or item.
     */
    action: string,
    /**
     * The session open when it was clicked.
     */
    session?: Session,
  }
  /**
   * A kanban card changed lane (Moe's board, crates/moe-db). Needs "board".
   */
  export interface CardMoved {
    id: bigint,
    project: string,
    title: string,
    /**
     * Lane it left and lane it is in now: inbox, building, validating, needs_you, ready, done.
     */
    fromLane: string,
    toLane: string,
    /**
     * Id in an outside tracker, e.g. "backboard:42".
     */
    externalId?: string,
  }
  export type Event = EventLoad | EventTick | EventSessionStart | EventTurnEnd | EventFocus | EventAction | EventCardMoved | EventLangChanged;
  /**
   * Once, right after the plugin is instantiated.
   */
  export interface EventLoad {
    tag: 'load',
  }
  /**
   * Every `every` seconds (plugin.json); seconds since start.
   */
  export interface EventTick {
    tag: 'tick',
    val: bigint,
  }
  export interface EventSessionStart {
    tag: 'session-start',
    val: Session,
  }
  export interface EventTurnEnd {
    tag: 'turn-end',
    val: TurnEnd,
  }
  /**
   * The user switched to this session.
   */
  export interface EventFocus {
    tag: 'focus',
    val: Session,
  }
  export interface EventAction {
    tag: 'action',
    val: ActionEvent,
  }
  /**
   * Only sent to plugins with the "board" permission.
   */
  export interface EventCardMoved {
    tag: 'card-moved',
    val: CardMoved,
  }
  /**
   * The user switched Moe's UI language (e.g. "en" or "pt-BR").
   */
  export interface EventLangChanged {
    tag: 'lang-changed',
    val: string,
  }
}
