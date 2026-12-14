import type {
  Config,
  DesktopSettings,
  GuardSettings,
  HotkeySettings,
  LauncherSettings,
  KeyboardSettings,
  NotesSettings,
  ProfileSettings,
  TriggerSettings,
  UiSettings,
  UpdateSettings,
} from "../types";

export type Patch = {
  enabled?: boolean;
  trigger?: Partial<TriggerSettings>;
  guard?: Partial<GuardSettings>;
  hotkeys?: Partial<HotkeySettings>;
  launcher?: Partial<LauncherSettings>;
  notes?: Partial<NotesSettings>;
  desktop?: Partial<DesktopSettings>;
  profiles?: Partial<ProfileSettings>;
  keyboard?: Partial<KeyboardSettings>;
  updates?: Partial<UpdateSettings>;
  ui?: Partial<UiSettings>;
};

export type UpdateConfig = (
  patch: Patch | ((current: Config) => Patch | null),
) => void;
