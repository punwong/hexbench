import { invoke } from "@tauri-apps/api/core";

export async function appendImages(paths: string[], latest: () => string) {
  const refs = await invoke<string[]>("notes_prepare_images", { paths });
  const body = latest();
  const additions = [...new Set(refs)].filter((ref) => !body.includes(ref));
  if (!additions.length) return body;
  return [body.trimEnd(), ...additions].filter(Boolean).join("\n\n") + "\n";
}
