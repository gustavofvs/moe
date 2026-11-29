declare module 'moe:plugin/board@0.1.0' {
  /**
   * Cards of a project, or of every project with none; urgent first, then oldest.
   *
   * @throws {Error & { payload: string }} The error of the result, as the `payload` of the thrown error.
   */
  export function listCards(project: string | undefined): Array<Card>;
  /**
   * Creates the card, or, when a card with this external-id exists, updates its
   * title, spec, urgent and note (not its lane). Returns the card id.
   *
   * @throws {Error & { payload: string }} The error of the result, as the `payload` of the thrown error.
   */
  export function upsert(card: NewCard): bigint;
  /**
   * Gives an existing card without an external id one (fails if taken).
   *
   * @throws {Error & { payload: string }} The error of the result, as the `payload` of the thrown error.
   */
  export function link(id: bigint, externalId: string): void;
  /**
   * Moves a card to a lane, optionally setting its note. Returns the card.
   *
   * @throws {Error & { payload: string }} The error of the result, as the `payload` of the thrown error.
   */
  export function moveTo(id: bigint, lane: string, note: string | undefined): Card;
  export interface Card {
    id: bigint,
    project: string,
    title: string,
    spec: string,
    /**
     * inbox, building, validating, needs_you, ready or done.
     */
    lane: string,
    urgent: boolean,
    /**
     * The worker's git branch, once one holds the card.
     */
    branch?: string,
    /**
     * Id in an outside tracker, e.g. "backboard:42"; unique.
     */
    externalId?: string,
    note?: string,
  }
  export interface NewCard {
    project: string,
    title: string,
    spec: string,
    /**
     * Lane of a card created now; default inbox.
     */
    lane?: string,
    urgent: boolean,
    externalId?: string,
    note?: string,
  }
}
