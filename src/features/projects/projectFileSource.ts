import { createContext } from "react";
import type { api } from "../../api";

// Remote readers have no native path lookup or lightweight revision probe.
// Never send a linked project ID or path to the local backend.
export type ProjectFileSource = Pick<typeof api, "listProjectFiles" | "readProjectFile">;
export const FileSource = createContext<ProjectFileSource | undefined>(undefined);
