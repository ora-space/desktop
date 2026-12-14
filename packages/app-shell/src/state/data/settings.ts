/** Cache identity owned by settings data; consumers never repeat its tuples. */
export const settingsKeys = {
  developerMode: ["developer-mode"] as const,
  notificationPreferences: ["notification-preferences"] as const,
  /** Every save of the notification preferences, shared by all mounted settings pages. */
  notificationPreferencesSave: ["notification-preferences", "save"] as const,
  runtimeLogLevel: ["runtime-log-level"] as const,
  proxySettings: ["proxy-settings"] as const,
  proxyCheckUrl: ["proxy-check-url"] as const,
  cloudConnection: ["cloud-connection"] as const,
};
