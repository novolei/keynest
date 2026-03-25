export type EntryKind = "model" | "service" | "infra" | "custom";

export interface KeyEntry {
  id: string;
  name: string;
  provider: string;
  key_hint: string;
  endpoint?: string | null;
  notes?: string | null;
  tags: string[];
  favorite: boolean;
  kind: EntryKind;
  created_at: string;
  updated_at: string;
  last_copied_at?: string | null;
}

export interface KeyEntryInput {
  id?: string | null;
  name: string;
  provider: string;
  secret: string;
  endpoint?: string | null;
  notes?: string | null;
  tags: string[];
  favorite: boolean;
  kind: EntryKind;
}

export interface ContextSnapshot {
  clipboard_text: string;
  active_app?: string | null;
  page_title?: string | null;
  page_url?: string | null;
  provider_guess?: string | null;
  key_candidate: boolean;
}
