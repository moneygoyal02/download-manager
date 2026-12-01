// Every piece of text the interface shows, in one place, so that other languages can be added
// without touching components. English is the only language for now.

export const strings = {
  views: {
    label: "Views",
    downloads: "Downloads",
    diagnostics: "Diagnostics",
  },
  toolbar: {
    settings: "Settings",
  },
  downloads: {
    emptyHeading: "No downloads yet",
    emptyBody:
      "The download engine is not part of this build yet. This window currently offers settings and diagnostics only.",
  },
  status: {
    connecting: "Engine: connecting",
    connected: (version: string, protocol: number) =>
      `Engine: connected, version ${version}, protocol ${protocol}`,
    unavailable: (message: string) => `Engine: unavailable. ${message}`,
  },
  settings: {
    title: "Settings",
    general: "General",
    theme: "Theme",
    themeOptions: {
      system: "Follow the system",
      light: "Light",
      dark: "Dark",
    },
    closeButton: "When the window is closed",
    closeButtonOptions: {
      tray: "Keep running in the tray",
      quit: "Quit the application",
    },
    close: "Close",
    loading: "Settings are not available until the engine has answered.",
    saveFailed: (message: string) => `The change could not be saved. ${message}`,
  },
  diagnostics: {
    heading: "Diagnostics",
    waiting: "Waiting for the engine.",
    unavailable: (message: string) => `The engine could not be reached. ${message}`,
    engineVersion: "Engine version",
    interfaceVersion: "Interface version",
    protocol: "Protocol version",
    capabilities: "Capabilities",
    noCapabilities: "None",
    schemaVersion: "Database schema version",
    dataFolder: "Data folder",
    logsFolder: "Logs folder",
    cacheFolder: "Cache folder",
    databaseFile: "Database file",
    localOnly:
      "These are the application's own files. They stay on this computer. Downloaded files are separate and go to the folder you choose.",
  },
} as const;
