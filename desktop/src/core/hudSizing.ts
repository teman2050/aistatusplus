export function hudCssToLogicalScale(devicePixelRatio: number, tauriScaleFactor: number): number {
  const webviewScale =
    Number.isFinite(devicePixelRatio) && devicePixelRatio > 0 ? devicePixelRatio : 1;
  const windowScale =
    Number.isFinite(tauriScaleFactor) && tauriScaleFactor > 0 ? tauriScaleFactor : 1;
  return Math.max(1, webviewScale / windowScale);
}
