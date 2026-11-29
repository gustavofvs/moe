/// <reference path="./moe-plugin-types.d.ts" />
declare module 'moe:plugin/handler@0.1.0' {
  export function onEvent(event: Event): void;
  export type Event = import('moe:plugin/types@0.1.0').Event;
}
