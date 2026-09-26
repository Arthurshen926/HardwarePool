import type { UiPairedPeer } from "./types";

const uuid = /^[0-9a-f]{8}(-[0-9a-f]{4}){3}-[0-9a-f]{12}$/;
export function parsePairedPeers(value: unknown): UiPairedPeer[] {
  if (!Array.isArray(value) || value.length > 64) throw new Error("已配对设备列表无效。");
  const seen = new Set<string>();
  return value.map(item => {
    const fields = item ? Object.keys(item).sort().join() : "";
    const hasPairingTime = fields === "displayName,nodeId,pairedAtMs,revoked";
    if (!item || (!hasPairingTime && fields !== "displayName,nodeId,revoked")
      || typeof item.nodeId !== "string" || !uuid.test(item.nodeId)
      || item.nodeId === "00000000-0000-0000-0000-000000000000" || seen.has(item.nodeId)
      || typeof item.displayName !== "string" || !item.displayName.trim() || item.displayName.length > 128
      || /[\u0000-\u001f\u007f]/.test(item.displayName) || typeof item.revoked !== "boolean"
      || (hasPairingTime && (!Number.isSafeInteger(item.pairedAtMs)
        || item.pairedAtMs < 0 || item.pairedAtMs > 8_640_000_000_000_000))) {
      throw new Error("已配对设备信息无效。");
    }
    seen.add(item.nodeId);
    return { nodeId: item.nodeId, displayName: item.displayName, revoked: item.revoked,
      ...(hasPairingTime ? { pairedAtMs: item.pairedAtMs } : {}) };
  });
}

export function controlConnectionError(error: unknown): string {
  const detail = error instanceof Error ? error.message : String(error);
  const hint = /DPAPI|credential could not be loaded/.test(detail)
    ? "无法读取当前 Windows 用户的配对凭据；请使用完成配对的同一用户启动软件。"
    : /unpaired|revoked/.test(detail)
      ? "设备尚未完成配对或已被吊销，请先完成双方的配对邀请导入。"
      : /already has an authenticated/.test(detail)
        ? "该设备已经连接，请在远程资源页查看。"
        : /numeric IP|endpoint is invalid/.test(detail)
          ? "请填写设备 IP 和 CapyIO 设置页的本机控制端口，不要填写无线调试端口。"
          : /invalid peer certificate|BadSignature|certificate.*mismatch/i.test(detail)
            ? "已到达 TLS 服务，但证书与当前 Windows 进程的配对记录不一致。确认使用平板 CapyIO 的本机控制端口（不是 Android 无线调试/ADB 端口）后，请展开下方“Windows 配对身份诊断”，核对进程账号和配对目录；若与原配对账号不同，请使用原账号或在当前账号重新配对。不会自动信任或覆盖证书。"
          : /pairing directory refresh failed/.test(detail)
            ? "无法重新读取本机配对记录，已停止连接，未使用旧凭据重试。"
          : /authenticated control connection failed|catalog receive failed/.test(detail)
            ? "连接未完成。请确认平板 CapyIO 正在运行，并核对其本机控制端口（不是 ADB 端口）；检查两端网络及防火墙。若证书不匹配，请核对配对设备。"
            : "连接未完成，请根据下方原因检查。";
  return `${hint}\n技术原因：${detail}`;
}
