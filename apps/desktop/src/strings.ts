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
      "The download engine is part of this program now, but this window cannot add or show downloads yet. It offers settings and diagnostics only. The Diagnostics view shows what the engine reports about itself.",
  },
  status: {
    downloads: (atWork: number, waiting: number) => `${atWork} at work, ${waiting} waiting`,
    notCounted: (reason: string) => `Downloads not counted. ${reason}`,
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
    downloadEngine: "Download engine",
    downloadEnginePresent: "Part of this program",
    downloadEngineAbsent: "Not part of this program",
    mode: "Resource mode",
    modes: {
      economy: "Economy",
      balanced: "Balanced",
      performance: "Performance",
    },
    credentials: "Sign-ins of downloads",
    credentialsKept: "Stored on this computer, sealed for your user account",
    credentialsNotKept: "Not stored on this system: held in memory until the engine stops",
    schemaVersion: "Database schema version",
    dataFolder: "Data folder",
    logsFolder: "Logs folder",
    cacheFolder: "Cache folder",
    databaseFile: "Database file",
    databaseMovedAside: "Earlier database, moved aside",
    databaseMovedAsideNote:
      "The engine could not read its database when it started. It moved the file aside and runs on a new, empty one: the earlier list of downloads and the earlier settings are not in use. Downloaded files are where they were.",
    localOnly:
      "These are the application's own files. They stay on this computer. Downloaded files are separate and go to the folder you choose.",
    reloadHeading: "This window",
    reloadNote:
      "If this window shows something that is out of date, its page can be loaded again. The engine is not stopped for it, and downloads go on.",
    reload: "Load the interface again",
    reloadFailed: (message: string) => `The interface could not be loaded again. ${message}`,
  },
} as const;
