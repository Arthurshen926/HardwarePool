import type { UiCapability } from "./types";

// Presentation of data bindings implemented by this build, not peer authority.
// Add another binding only when its host negotiates and owns a real data worker.
const integratedRemoteBindings = [
  { capabilityClass: "touchpad", sourceProfile: "capyio.input.touchpad-frames/1" },
] as const;

export function hasIntegratedRemoteDataBinding(capability: UiCapability): boolean {
  return !capability.local && !capability.simulated && integratedRemoteBindings.some(binding =>
    capability.capabilityClass === binding.capabilityClass
    && capability.ports.some(port => port.direction === "source" && port.profile === binding.sourceProfile));
}

export function remoteResourceUseHint(capability: UiCapability): { label: string; detail: string } | null {
  if (capability.local) return null;
  if (capability.simulated) return { label: "演示资源", detail: "演示目录不代表可使用的真实硬件。" };
  if (hasIntegratedRemoteDataBinding(capability)) {
    return {
      label: capability.availability === "offline" ? "触控板当前离线" : "触控板可申请",
      detail: "进入资源详情申请使用；对端允许且本机接收器就绪后才能开始控制。",
    };
  }
  return {
    label: "需通过实验功能入口配置",
    detail: "此资源尚未接入统一连接的一键使用。已有兼容功能可从相应实验入口配置；查看目录不会启动硬件。",
  };
}
