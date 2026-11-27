import type { UiCapability, UiRoute } from "./types";

export function routeHasCapability(route: UiRoute, cap: UiCapability): boolean {
  return (route.source.nodeId === cap.nodeId && route.sourceCapabilityId === cap.id)
    || (route.sink.nodeId === cap.nodeId && route.sinkCapabilityId === cap.id);
}
