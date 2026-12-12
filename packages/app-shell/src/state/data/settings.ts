/** Cache identity owned by settings data; consumers never repeat its tuples. */
export const settingsKeys = {
  developerMode: ["developer-mode"] as const,
  notificationPreferences: ["notification-preferences"] as const,
  runtimeLogLevel: ["runtime-log-level"] as const,
  proxySettings: ["proxy-settings"] as const,
  proxyCheckUrl: ["proxy-check-url"] as const,
  cloudConnection: ["cloud-connection"] as const,
};
