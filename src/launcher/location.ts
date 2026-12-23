export type LauncherScope =
  | { kind: "all" }
  | { kind: "folder"; base: string; label: string; pinned?: boolean }
  | { kind: "notes" };

export type SavedLocation = {
  kind: LauncherScope["kind"];
  base: string;
  label: string;
  path: string;
  pinned: boolean;
};

export type LocationListing = {
  allVisible: boolean;
  categories: ReadonlyArray<{ name: string; path: string; hidden: boolean }>;
  folders: readonly string[];
  notesEnabled: boolean;
  rememberLocation: boolean;
  lastKind: string;
  lastBase: string;
  lastLabel: string;
  lastPath: string;
  lastPinned: boolean;
};

export type RestoredLocation = {
  scope: LauncherScope;
  path: string;
  usePinnedView: boolean;
};

function folderLabel(path: string): string {
  const trimmed = path.replace(/[\\/]+$/, "");
  const index = Math.max(trimmed.lastIndexOf("\\"), trimmed.lastIndexOf("/"));
  return index >= 0 ? trimmed.slice(index + 1) : trimmed;
}

export function savedLocation(scope: LauncherScope, path: string): SavedLocation {
  const folder = scope.kind === "folder";
  return {
    kind: scope.kind,
    base: folder ? scope.base : "",
    label: folder ? scope.label : "",
    path: folder ? path : "",
    pinned: folder ? !!scope.pinned : false,
  };
}

export function restoreLocation(listing: LocationListing | null): RestoredLocation {
  const base = listing?.lastBase ?? "";
  const category = listing?.categories.find((item) => !item.hidden && item.path === base);
  const pinned = !!(
    base &&
    listing &&
    listing.folders.includes(base) &&
    (listing.lastPinned || !category)
  );
  const restoreFolder =
    listing?.rememberLocation && listing.lastKind === "folder" && (pinned || !!category);
  const restoreNotes = !!(
    listing?.rememberLocation &&
    listing.lastKind === "notes" &&
    listing.notesEnabled
  );
  const first =
    listing && !listing.allVisible && !restoreFolder && !restoreNotes
      ? listing.categories.find((item) => !item.hidden)
      : undefined;
  const fallback =
    listing && !listing.allVisible && !restoreFolder && !restoreNotes && !first
      ? listing.folders[0]
      : undefined;

  if (listing && restoreNotes) {
    return { scope: { kind: "notes" }, path: "", usePinnedView: false };
  }
  if (listing && restoreFolder) {
    return {
      scope: {
        kind: "folder",
        base,
        label: listing.lastLabel || folderLabel(base),
        pinned,
      },
      path: listing.lastPath || base,
      usePinnedView: pinned,
    };
  }
  const folder = first?.path ?? fallback;
  if (folder) {
    return {
      scope: {
        kind: "folder",
        base: folder,
        label: first?.name ?? folderLabel(folder),
        pinned: !first,
      },
      path: folder,
      usePinnedView: !first,
    };
  }
  return { scope: { kind: "all" }, path: "", usePinnedView: false };
}
