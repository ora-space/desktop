import { createContext } from "react";
import type { Session } from "@ora/contracts";
export const VersionContext = createContext<{
  session: Session;
  sessions: readonly Session[];
  select: (id: string) => void;
} | null>(null);
