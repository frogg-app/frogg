import { useAppSettings } from "@/hooks/use-settings";

/**
 * Whether the sidebar runs in its project-first layout (the default).
 *
 * Every project-first branch in shared code goes through this one hook, so a fork that does not
 * want the layout can make it return `false` (or drop `src/project-first/`) and keep the classic
 * sidebar untouched.
 */
export function useProjectFirstSidebar(): boolean {
  return useAppSettings().settings.sidebarLayout !== "classic";
}
