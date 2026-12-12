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
  groups: {
    all: "All",
    at_work: "At work",
    waiting: "Waiting",
    paused: "Paused",
    waits_for_you: "Waits for you",
    failed: "Failed",
    completed: "Completed",
  },
  list: {
    // What the table is called, by the group it shows.
    labels: {
      all: "All downloads",
      at_work: "Downloads at work",
      waiting: "Waiting downloads",
      paused: "Paused downloads",
      waits_for_you: "Downloads that wait for you",
      failed: "Failed downloads",
      completed: "Completed downloads",
    },
    columns: {
      name: "Name",
      size: "Size",
      progress: "Progress",
      speed: "Speed",
      time_left: "Time left",
      state: "State",
      added: "Added",
      completed: "Completed",
      connections: "Connections",
      address: "Address",
    },
    states: {
      queued: "Waiting",
      connecting: "Connecting",
      downloading: "Fetching",
      waiting_retry: "Waiting to try again",
      needs_attention: "Waits for you",
      paused: "Paused",
      stopped: "Stopped",
      verifying: "Checking",
      processing: "Processing",
      completed: "Completed",
      failed: "Failed",
    },
    search: "Search",
    searchLabel: "Search the downloads",
    found: (count: string) => `${count} found`,
    reading: "Reading the downloads.",
    rowOnItsWay: "Reading this row.",
    notRead: (reason: string) => `The downloads could not be read. ${reason}`,
    outOfDate: (reason: string) =>
      `This list could not be read again and may be out of date. ${reason}`,
    tryAgain: "Try again",
    emptyHeading: "No downloads yet",
    emptyBody:
      "Nothing is on record. This window shows the downloads the engine has on record; it cannot add one yet. Until it can, it offers settings and diagnostics.",
    emptyGroup: "No download is in this group.",
    noneFound: (text: string) => `No download here has “${text}” in its name or its address.`,
    tooLong: (shown: string) =>
      `This list is too long to be laid out to its end: its first ${shown} rows can be scrolled to. A group or a search makes it shorter.`,
  },
  commands: {
    toolbar: "Commands for downloads",
    labels: {
      start: "Start",
      pause: "Pause",
      resume: "Resume",
      stop: "Stop",
      remove: "Remove",
      copy: "Copy address",
      clear_completed: "Clear completed",
    },
    menu: "Commands for the selected downloads",
    more: "More",
    moreMenu: "More commands",
    // Why a command is not offered. A button that is not offered says so to whoever asks it.
    busy: "The last command is still being carried out.",
    nothingSelected: "No download is selected, and the keys are on none.",
    doesNothingForOne: (label: string, how: string) =>
      `${label} does nothing for a download that ${how}.`,
    doesNothingForSeveral: (label: string, count: string) =>
      `${label} does nothing for any of the ${count} selected downloads.`,
    doesNothingHere: (label: string) =>
      `${label} does nothing for any download that is listed here.`,
    startInstead: "Start begins it again.",
    nothingListed: "No download is listed here.",
    nothingCompleted: "No download is complete.",
    copyNotForEverything:
      "The addresses of everything that is listed are not copied at once. Select the downloads one by one.",
    // How a download is, for the sentences above and for what a command left alone.
    how: {
      queued: "waits for a place",
      connecting: "is at work",
      downloading: "is at work",
      waiting_retry: "is at work",
      verifying: "is at work",
      processing: "is at work",
      needs_attention: "waits for you",
      paused: "is paused",
      stopped: "is stopped",
      completed: "is complete",
      failed: "has failed",
    },
    // What a command did, for whoever listens and does not look.
    done: (label: string, downloads: string) => `${label}: done for ${downloads}.`,
    doneAndLeft: (label: string, downloads: string, left: string) =>
      `${label}: done for ${downloads}, nothing done for ${left}.`,
    // What a command left alone, for everybody.
    left: (label: string, left: string, asked: string) =>
      `${label} did nothing for ${left} of ${asked}:`,
    leftAll: (label: string, downloads: string) => `${label} did nothing for ${downloads}:`,
    leftAs: (name: string, how: string) => `${name} ${how}`,
    leftSeveralAs: (downloads: string, how: string) => `${downloads}: each ${how}`,
    leftBecause: (name: string, reason: string) => `${name}: ${reason}`,
    leftMore: (downloads: string) => `and ${downloads} more`,
    notFound: "is no longer on record",
    failed: (label: string, reason: string) => `${label} could not be carried out. ${reason}`,
    failedOnTheWay: (label: string, downloads: string, reason: string) =>
      `${label} was done for ${downloads} and then could not be carried on. ${reason}`,
    copied: (addresses: string) => `Copied ${addresses} to the clipboard.`,
    notCopied: (reason: string) => `The address could not be copied. ${reason}`,
    dismiss: "Dismiss",
  },
  // Counted things, as they are written: "1 download", "12 downloads".
  counted: {
    downloads: (count: number, written: string) =>
      count === 1 ? "1 download" : `${written} downloads`,
    addresses: (count: number, written: string) =>
      count === 1 ? "1 address" : `${written} addresses`,
    files: (count: number, written: string) => (count === 1 ? "1 file" : `${written} files`),
  },
  selection: {
    some: (count: string) => `${count} selected`,
    everything: (count: string) => `All ${count} selected`,
    everythingNotCounted: "All selected",
    selectAll: (count: string) => `Select all ${count}`,
    clear: "Clear selection",
    everythingIsWhole:
      "Everything that is listed is selected as a whole. Clear the selection to choose downloads one by one.",
    tooMany: (most: string) =>
      `No more than ${most} downloads are selected one by one. "Select all" selects everything that is listed, however many there are.`,
  },
  ask: {
    cancel: "Cancel",
    close: "Close",
    counting: "Counting the downloads.",
    // A command for everything that is listed, which says first how many downloads it is for.
    everythingTitle: (label: string, downloads: string) => `${label} ${downloads}?`,
    everythingBody: (label: string) =>
      `These are all the downloads listed here that ${label} does something for.`,
    everythingNone: (label: string) =>
      `${label} does nothing for any download that is listed here.`,
    everythingConfirm: (label: string, downloads: string) => `${label} ${downloads}`,
    // Removing.
    removeTitle: (downloads: string) => `Remove ${downloads} from the list?`,
    removeTitleOne: (name: string) => `Remove ${name} from the list?`,
    removeRecords: (count: number) =>
      count === 1 ? "Its record is taken off the list." : "Their records are taken off the list.",
    removeUnfinished:
      "What was fetched of a download that is not complete is deleted with its record.",
    removeNone: "No download is listed here.",
    deleteFiles: (count: number, written: string) =>
      count === 1
        ? "Also delete the file of the completed download from the disk"
        : `Also delete the files of the ${written} completed downloads from the disk`,
    deleteFilesNote: "Without this, every completed file stays where it is.",
    removeConfirm: (downloads: string) => `Remove ${downloads}`,
    removeAndDeleteConfirm: (downloads: string, files: string) =>
      `Remove ${downloads} and delete ${files}`,
    // Clearing the completed ones.
    clearTitle: (downloads: string) => `Clear ${downloads} from the list?`,
    clearBody:
      "The records of the completed downloads are taken off the list. Their files stay where they are.",
    clearConfirm: (downloads: string) => `Clear ${downloads}`,
  },
  said: {
    // What is said of a download somebody follows when it changes its state.
    state: (name: string, state: string) => `${name}: ${state}`,
    states: (downloads: string, parts: string) => `${downloads} changed their state: ${parts}`,
    statePart: (count: string, state: string) => `${count} ${state}`,
    label: "What happened",
  },
  status: {
    downloads: (atWork: number, waiting: number) => `${atWork} at work, ${waiting} waiting`,
    notCounted: (reason: string) => `Downloads not counted. ${reason}`,
    mode: (name: string) => `${name} mode`,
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
