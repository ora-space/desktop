import { create } from "zustand";

/** Transient selection and filter state shared between the sidebar list and detail pane. */
interface NativeSessionsState {
  selectedKey: string | null;
  /** Selected harness ids; empty means show every harness. */
  selectedHarnesses: string[];
  /** Selected normalized project path; `null` means show every project. */
  selectedProject: string | null;
  searchQuery: string;
  /** Whether zero-message empty sessions are shown in the sidebar list. */
  showEmpty: boolean;
  setSelectedKey: (key: string | null) => void;
  toggleHarness: (harnessId: string) => void;
  clearHarnesses: () => void;
  setSelectedProject: (cwd: string | null) => void;
  setSearchQuery: (query: string) => void;
  setShowEmpty: (show: boolean) => void;
  resetFilters: () => void;
}

/** Coordinates the sidebar session list with the full-width transcript reader. */
export const useNativeSessionsStore = create<NativeSessionsState>()((set) => ({
  selectedKey: null,
  selectedHarnesses: [],
  selectedProject: null,
  searchQuery: "",
  showEmpty: false,
  setSelectedKey: (selectedKey) => set({ selectedKey }),
  toggleHarness: (harnessId) =>
    set((state) => {
      const exists = state.selectedHarnesses.includes(harnessId);
      return {
        selectedHarnesses: exists
          ? state.selectedHarnesses.filter((id) => id !== harnessId)
          : [...state.selectedHarnesses, harnessId],
      };
    }),
  clearHarnesses: () => set({ selectedHarnesses: [] }),
  setSelectedProject: (selectedProject) => set({ selectedProject }),
  setSearchQuery: (searchQuery) => set({ searchQuery }),
  setShowEmpty: (showEmpty) => set({ showEmpty }),
  resetFilters: () =>
    set({
      selectedHarnesses: [],
      selectedProject: null,
      searchQuery: "",
    }),
}));
