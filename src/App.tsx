import { useEffect, useMemo, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import {
  ClipboardPen,
  Cloud,
  Copy,
  Eye,
  EyeOff,
  Globe,
  KeyRound,
  Lock,
  Plus,
  Search,
  ServerCog,
  Sparkles,
  Star,
  Trash2,
  WandSparkles,
  Zap,
} from "lucide-react";
import clsx from "clsx";
import type { ContextSnapshot, EntryKind, KeyEntry, KeyEntryInput } from "./types";

const kindMeta: Record<EntryKind, { icon: typeof KeyRound; label: string }> = {
  model: { icon: Sparkles, label: "模型服务" },
  service: { icon: Cloud, label: "网络服务" },
  infra: { icon: ServerCog, label: "基础设施" },
  custom: { icon: KeyRound, label: "自定义" },
};

const quickTemplates: Array<Pick<KeyEntryInput, "name" | "provider" | "endpoint" | "kind">> = [
  { name: "OpenAI", provider: "OpenAI", endpoint: "https://api.openai.com/v1", kind: "model" },
  { name: "Anthropic", provider: "Anthropic", endpoint: "https://api.anthropic.com", kind: "model" },
  { name: "OpenRouter", provider: "OpenRouter", endpoint: "https://openrouter.ai/api/v1", kind: "model" },
  { name: "Ollama", provider: "Ollama", endpoint: "http://localhost:11434", kind: "model" },
  { name: "GitHub", provider: "GitHub", endpoint: "https://api.github.com", kind: "service" },
  { name: "Cloudflare", provider: "Cloudflare", endpoint: "https://api.cloudflare.com/client/v4", kind: "infra" },
];

const emptyDraft: KeyEntryInput = {
  name: "",
  provider: "",
  secret: "",
  endpoint: "",
  notes: "",
  tags: [],
  favorite: false,
  kind: "model",
};

function App() {
  const [entries, setEntries] = useState<KeyEntry[]>([]);
  const [activeId, setActiveId] = useState<string | null>(null);
  const [draft, setDraft] = useState<KeyEntryInput>(emptyDraft);
  const [query, setQuery] = useState("");
  const [showFavoritesOnly, setShowFavoritesOnly] = useState(false);
  const [secretPreview, setSecretPreview] = useState<string | null>(null);
  const [revealSecret, setRevealSecret] = useState(false);
  const [status, setStatus] = useState<string>("Your local key vault is ready.");
  const [isSaving, setIsSaving] = useState(false);
  const [snapshot, setSnapshot] = useState<ContextSnapshot | null>(null);
  const [toast, setToast] = useState<{ title: string; detail: string } | null>(null);
  const [showSplash, setShowSplash] = useState(true);

  function showToast(title: string, detail: string) {
    setToast({ title, detail });
  }

  async function refreshEntries(options?: { preserveSelection?: boolean }) {
    const list = await invoke<KeyEntry[]>("list_entries");
    setEntries(list);
    if (!options?.preserveSelection) {
      setActiveId((current) => current ?? list[0]?.id ?? null);
    }
  }

  useEffect(() => {
    refreshEntries().catch((error) => {
      setStatus(`加载失败：${String(error)}`);
    });
  }, []);

  useEffect(() => {
    const timer = window.setTimeout(() => {
      setShowSplash(false);
    }, 1200);

    return () => {
      window.clearTimeout(timer);
    };
  }, []);

  const isDraftDirty = useMemo(() => {
    if (draft.id) {
      return false;
    }

    return (
      draft.name.trim().length > 0 ||
      draft.provider.trim().length > 0 ||
      draft.secret.trim().length > 0 ||
      (draft.endpoint ?? "").trim().length > 0 ||
      (draft.notes ?? "").trim().length > 0 ||
      draft.tags.length > 0 ||
      draft.favorite ||
      draft.kind !== "model"
    );
  }, [draft]);

  useEffect(() => {
    let unlisten: (() => void) | undefined;
    listen("entries-updated", async () => {
      setStatus("已识别并保存新的密钥。");
      await refreshEntries({ preserveSelection: isDraftDirty });
    }).then((cleanup) => {
      unlisten = cleanup;
    });

    return () => {
      unlisten?.();
    };
  }, []);

  useEffect(() => {
    let unlistenFocus: (() => void) | undefined;
    listen("tauri://focus", () => {
      if (!isDraftDirty) {
        refreshEntries().catch(() => undefined);
      }
    }).then((cleanup) => {
      unlistenFocus = cleanup;
    });

    return () => {
      unlistenFocus?.();
    };
  }, [isDraftDirty]);

  useEffect(() => {
    if (!toast) {
      return;
    }

    const timeout = window.setTimeout(() => {
      setToast(null);
    }, 1800);

    return () => {
      window.clearTimeout(timeout);
    };
  }, [toast]);

  const selected = useMemo(
    () => entries.find((entry) => entry.id === activeId) ?? null,
    [activeId, entries],
  );

  useEffect(() => {
    if (!selected) {
      return;
    }

    setDraft({
      id: selected.id,
      name: selected.name,
      provider: selected.provider,
      secret: "",
      endpoint: selected.endpoint ?? "",
      notes: selected.notes ?? "",
      tags: selected.tags,
      favorite: selected.favorite,
      kind: selected.kind,
    });
    setSecretPreview(null);
    setRevealSecret(false);
  }, [selected]);

  const filteredEntries = useMemo(() => {
    const normalized = query.trim().toLowerCase();
    return entries.filter((entry) => {
      if (showFavoritesOnly && !entry.favorite) {
        return false;
      }

      if (!normalized) {
        return true;
      }

      return [
        entry.name,
        entry.provider,
        entry.endpoint ?? "",
        entry.notes ?? "",
        entry.tags.join(" "),
      ]
        .join(" ")
        .toLowerCase()
        .includes(normalized);
    });
  }, [entries, query, showFavoritesOnly]);

  const groupedCounts = useMemo(() => {
    return entries.reduce<Record<EntryKind, number>>(
      (acc, entry) => {
        acc[entry.kind] += 1;
        return acc;
      },
      { model: 0, service: 0, infra: 0, custom: 0 },
    );
  }, [entries]);

  async function handleSave() {
    if (!draft.name.trim() || !draft.provider.trim()) {
      setStatus("名称和服务商不能为空。");
      return;
    }

    if (!draft.id && !draft.secret.trim()) {
      setStatus("新建记录时需要填写密钥。");
      return;
    }

    setIsSaving(true);

    try {
      const payload: KeyEntryInput = {
        ...draft,
        name: draft.name.trim(),
        provider: draft.provider.trim(),
        endpoint: draft.endpoint?.trim() || null,
        notes: draft.notes?.trim() || null,
        tags: draft.tags.map((tag) => tag.trim()).filter(Boolean),
      };

      const saved = await invoke<KeyEntry>("save_entry", { input: payload });
      await refreshEntries();
      setActiveId(saved.id);
      setStatus(`已保存 ${saved.name}。`);
      showToast("保存成功", `${saved.name} 已更新`);
      if (draft.secret) {
        setDraft((current) => ({ ...current, secret: "" }));
      }
    } catch (error) {
      setStatus(`保存失败：${String(error)}`);
    } finally {
      setIsSaving(false);
    }
  }

  async function handleDelete() {
    if (!selected) {
      return;
    }

    const confirmed = window.confirm(`删除 ${selected.name} 吗？这会同时删除本地加密保存的密钥。`);
    if (!confirmed) {
      return;
    }

    try {
      await invoke("delete_entry", { id: selected.id });
      setStatus(`已删除 ${selected.name}。`);
      showToast("已删除记录", `${selected.name} 已移出钥匙包`);
      setActiveId(null);
      setDraft(emptyDraft);
      await refreshEntries();
    } catch (error) {
      setStatus(`删除失败：${String(error)}`);
    }
  }

  async function handleReveal() {
    if (!selected) {
      return;
    }

    try {
      const secret = await invoke<string>("get_secret", { id: selected.id });
      setSecretPreview(secret);
      setRevealSecret((current) => !current);
    } catch (error) {
      setStatus(`无法读取密钥：${String(error)}`);
    }
  }

  async function handleCopy() {
    if (!selected) {
      return;
    }

    try {
      await invoke("copy_secret", { id: selected.id });
      setStatus(`已复制 ${selected.name} 到剪贴板。`);
      showToast("已复制密钥", `${selected.name} 已复制到剪贴板`);
      await refreshEntries();
    } catch (error) {
      setStatus(`复制失败：${String(error)}`);
    }
  }

  function startNewEntry(template?: Pick<KeyEntryInput, "name" | "provider" | "endpoint" | "kind">) {
    setActiveId(null);
    setSecretPreview(null);
    setRevealSecret(false);
    setDraft({
      ...emptyDraft,
      ...template,
      endpoint: template?.endpoint ?? "",
    });
  }

  async function hydrateFromContext() {
    try {
      const context = await invoke<ContextSnapshot>("collect_context_snapshot");
      setSnapshot(context);

      setDraft((current) => ({
        ...current,
        name: current.id ? current.name : context.provider_guess ?? current.name,
        provider: context.provider_guess ?? current.provider,
        endpoint: context.page_url ?? current.endpoint,
        notes:
          current.notes ||
          [
            context.active_app ? `来源应用：${context.active_app}` : null,
            context.page_title ? `页面标题：${context.page_title}` : null,
          ]
            .filter(Boolean)
            .join("\n"),
        secret: context.key_candidate ? context.clipboard_text : current.secret,
      }));

      if (context.provider_guess) {
        setStatus(`已识别到服务商：${context.provider_guess}`);
      } else {
        setStatus("已抓取当前上下文，你可以继续确认后保存。");
      }
    } catch (error) {
      setStatus(`上下文采集失败：${String(error)}`);
    }
  }

  function updateTagList(value: string) {
    setDraft((current) => ({
      ...current,
      tags: value
        .split(",")
        .map((tag) => tag.trim())
        .filter(Boolean),
    }));
  }

  const stats = useMemo(() => {
    return {
      total: entries.length,
      favorites: entries.filter((entry) => entry.favorite).length,
      recent: entries.filter((entry) => entry.last_copied_at).length,
    };
  }, [entries]);

  async function toggleFavorite(entry: KeyEntry) {
    try {
      await invoke("save_entry", {
        input: {
          id: entry.id,
          name: entry.name,
          provider: entry.provider,
          secret: "",
          endpoint: entry.endpoint ?? "",
          notes: entry.notes ?? "",
          tags: entry.tags,
          favorite: !entry.favorite,
          kind: entry.kind,
        },
      });
      await refreshEntries({ preserveSelection: isDraftDirty });
    } catch (error) {
      setStatus(`收藏更新失败：${String(error)}`);
    }
  }

  return (
    <div className="shell">
      {showSplash && (
        <div className="splash-screen" aria-hidden="true">
          <div className="splash-card">
            <img src="/shell.jpg" alt="" className="splash-icon" />
            <div>
              <p className="splash-eyebrow">KEYNEST</p>
              <h2>贝壳钥匙包</h2>
              <span>安全收纳你的 API 密钥</span>
            </div>
          </div>
        </div>
      )}
      {toast && (
        <div className="action-toast" role="status" aria-live="polite">
          <strong>{toast.title}</strong>
          <span>{toast.detail}</span>
        </div>
      )}

      <aside className="sidebar">
        <div className="brand-card">
          <div className="brand-mark">
            <img src="/shell.jpg" alt="贝壳钥匙包" />
          </div>
          <div>
            <p className="eyebrow">Local Secure Vault</p>
            <h1>贝壳钥匙包</h1>
          </div>
        </div>

        <button className="primary-button" onClick={() => startNewEntry()}>
          <Plus size={16} />
          新建记录
        </button>

        <button className="ghost-toggle wide" onClick={() => hydrateFromContext()}>
          <ClipboardPen size={15} />
          快捷采集
        </button>

        <div className="sidebar-section">
          <p className="section-label">总览</p>
          <div className="stats-grid">
            <StatCard label="密钥数" value={stats.total} />
            <StatCard label="收藏数" value={stats.favorites} />
            <StatCard label="近期复制" value={stats.recent} />
          </div>
        </div>

        <div className="sidebar-section">
          <p className="section-label">快速模板</p>
          <div className="template-list">
            {quickTemplates.map((template) => (
              <button
                key={template.name}
                className="template-pill"
                onClick={() => startNewEntry(template)}
              >
                <WandSparkles size={14} />
                {template.name}
              </button>
            ))}
          </div>
        </div>

        <div className="sidebar-section">
          <p className="section-label">分类</p>
          <div className="kind-list">
            {(Object.keys(kindMeta) as EntryKind[]).map((kind) => {
              const meta = kindMeta[kind];
              const Icon = meta.icon;
              return (
                <div key={kind} className="kind-row">
                  <span className="kind-icon">
                    <Icon size={14} />
                  </span>
                  <span>{meta.label}</span>
                  <span className="kind-count">{groupedCounts[kind]}</span>
                </div>
              );
            })}
          </div>
        </div>
      </aside>

      <main className="main-panel">
        <section className="panel list-panel">
          <div className="toolbar">
            <label className="search-box">
              <Search size={16} />
              <input
                value={query}
                onChange={(event) => setQuery(event.target.value)}
                placeholder="搜索服务商、接口、标签..."
              />
            </label>
            <button
              className={clsx("ghost-toggle", showFavoritesOnly && "active")}
              onClick={() => setShowFavoritesOnly((current) => !current)}
            >
              <Star size={15} />
              只看收藏
            </button>
          </div>

          <div className="entry-list">
            {filteredEntries.map((entry) => {
              const Icon = kindMeta[entry.kind].icon;
              return (
                <div
                  key={entry.id}
                  className={clsx("entry-card", activeId === entry.id && "active")}
                  onClick={() => setActiveId(entry.id)}
                  role="button"
                  tabIndex={0}
                  onKeyDown={(event) => {
                    if (event.key === "Enter" || event.key === " ") {
                      event.preventDefault();
                      setActiveId(entry.id);
                    }
                  }}
                >
                  <div className="entry-card-header">
                    <div className="entry-dot-wrap">
                      <Icon size={16} />
                    </div>
                    <div className="entry-card-meta">
                      <div className="entry-title-row">
                        <h3>{entry.name}</h3>
                        <button
                          className={clsx("favorite-toggle-button", entry.favorite && "active")}
                          onClick={(event) => {
                            event.stopPropagation();
                            void toggleFavorite(entry);
                          }}
                          aria-label={entry.favorite ? "取消收藏" : "设为收藏"}
                        >
                          <Star size={14} fill={entry.favorite ? "currentColor" : "none"} />
                        </button>
                      </div>
                      <p>{entry.provider}</p>
                    </div>
                    <button
                      className="entry-delete-button"
                      onClick={(event) => {
                        event.stopPropagation();
                        setActiveId(entry.id);
                        void invoke("delete_entry", { id: entry.id })
                          .then(async () => {
                            setStatus(`已删除 ${entry.name}。`);
                            showToast("已删除记录", `${entry.name} 已移出钥匙包`);
                            if (activeId === entry.id) {
                              setActiveId(null);
                              setDraft(emptyDraft);
                            }
                            await refreshEntries();
                          })
                          .catch((error) => {
                            setStatus(`删除失败：${String(error)}`);
                          });
                      }}
                      aria-label={`删除 ${entry.name}`}
                    >
                      <Trash2 size={14} />
                    </button>
                  </div>

                  <div className="entry-card-footer">
                    <span className="hint-chip">{entry.kind}</span>
                    <span className="muted-chip">{entry.tags.slice(0, 2).join(" · ") || "local_vault"}</span>
                    {entry.endpoint && <span className="muted-meta">{new URL(entry.endpoint).host}</span>}
                  </div>
                </div>
              );
            })}

            {filteredEntries.length === 0 && (
              <div className="empty-state">
                <p>当前视图里没有匹配项。</p>
                <span>试试换个关键词，或者直接新建一条记录。</span>
              </div>
            )}
          </div>
        </section>

        <section className="panel detail-panel">
          <div className="detail-header">
            <div>
              <p className="eyebrow">Console</p>
              <h2>{draft.id ? "编辑安全记录" : "新建安全记录"}</h2>
            </div>
            {selected && (
              <div className="detail-actions">
                <button className="icon-button" onClick={handleReveal}>
                  {revealSecret ? <EyeOff size={16} /> : <Eye size={16} />}
                </button>
                <button className="icon-button" onClick={handleCopy}>
                  <Copy size={16} />
                </button>
                <button
                  className={clsx("icon-button", "favorite-action", draft.favorite && "active")}
                  onClick={() => setDraft((current) => ({ ...current, favorite: !current.favorite }))}
                >
                  <Star size={16} fill={draft.favorite ? "currentColor" : "none"} />
                </button>
                <button className="icon-button danger" onClick={handleDelete}>
                  <Trash2 size={16} />
                </button>
              </div>
            )}
          </div>

          <div className="form-grid">
            <Field label="显示名称">
              <input
                value={draft.name}
                onChange={(event) => setDraft((current) => ({ ...current, name: event.target.value }))}
                placeholder="例如：OpenAI 生产环境"
              />
            </Field>

            <Field label="服务商">
              <input
                value={draft.provider}
                onChange={(event) => setDraft((current) => ({ ...current, provider: event.target.value }))}
                placeholder="例如：OpenAI / Anthropic / Cloudflare"
              />
            </Field>

            <Field label="分类">
              <select
                value={draft.kind}
                onChange={(event) =>
                  setDraft((current) => ({ ...current, kind: event.target.value as EntryKind }))
                }
              >
                {(Object.keys(kindMeta) as EntryKind[]).map((kind) => (
                  <option key={kind} value={kind}>
                    {kindMeta[kind].label}
                  </option>
                ))}
              </select>
            </Field>

            <Field label="接口地址">
              <input
                value={draft.endpoint ?? ""}
                onChange={(event) => setDraft((current) => ({ ...current, endpoint: event.target.value }))}
                placeholder="https://api.example.com"
              />
            </Field>
          </div>

          <Field label={draft.id ? "更新密钥（可选）" : "密钥内容"}>
            <textarea
              value={draft.secret}
              onChange={(event) => setDraft((current) => ({ ...current, secret: event.target.value }))}
              placeholder={draft.id ? "留空则保留原密钥" : "粘贴你的 API Key"}
              rows={4}
            />
          </Field>

          {selected && (
            <button className="secret-preview" onClick={handleCopy}>
              <div className="secret-preview-key">
                <p className="section-label">当前已存密钥</p>
                <code>{revealSecret ? secretPreview ?? "Unlock to reveal" : selected.key_hint}</code>
              </div>
              <p className="supporting-text secret-preview-note">
                真正的密钥保存在本地加密存储中，这里只会按需显示。
              </p>
            </button>
          )}

          <Field label="标签">
            <input
              value={draft.tags.join(", ")}
              onChange={(event) => updateTagList(event.target.value)}
              placeholder="例如：生产、计费、备用"
            />
          </Field>

          <Field label="备注">
            <textarea
              value={draft.notes ?? ""}
              onChange={(event) => setDraft((current) => ({ ...current, notes: event.target.value }))}
              placeholder="比如轮换策略、负责人、额度说明……"
              rows={4}
            />
          </Field>

          <label className="favorite-toggle">
            <input
              type="checkbox"
              checked={draft.favorite}
              onChange={(event) => setDraft((current) => ({ ...current, favorite: event.target.checked }))}
            />
            将这条记录固定在前面
          </label>

          <div className="save-row">
            <button className="primary-button" onClick={handleSave} disabled={isSaving}>
              <Lock size={16} />
              {isSaving ? "保存中..." : draft.id ? "保存修改" : "创建记录"}
            </button>
            <span className="status-line">{status}</span>
          </div>
        </section>
      </main>
    </div>
  );
}

function Field(props: { label: string; children: React.ReactNode }) {
  return (
    <label className="field">
      <span>{props.label}</span>
      {props.children}
    </label>
  );
}

function StatCard(props: { label: string; value: number }) {
  return (
    <div className="stat-card">
      <span>{props.label}</span>
      <strong>{props.value}</strong>
    </div>
  );
}

export default App;
