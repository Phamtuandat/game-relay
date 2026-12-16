import { StrictMode, type CSSProperties, useCallback, useEffect, useRef, useState } from 'react';
import { createRoot } from 'react-dom/client';
import { convertFileSrc } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import {
  Archive, ArrowUpRight, Check, ChevronDown, CircleAlert, CloudDownload, Download, ExternalLink,
  Gamepad2, HardDrive, LayoutGrid, LibraryBig, List, LoaderCircle, Menu, Play, Plus, RefreshCw, Search,
  Settings, X,
} from 'lucide-react';
import '@fontsource-variable/manrope';
import '@fontsource/space-mono/400.css';
import {
  artworkBase, clients, demoSnapshot, desktop, emptySnapshot, errorText, libraryApi,
  type Account, type Client, type Download as SteamDownload, type Game, type Snapshot,
  type SteamArtwork, type SteamGameStatus,
} from './model';
import brandIcon from '../src-tauri/icons/128x128.png';
import { Modal } from './Modal';
import { SaveVault } from './SaveVault';
import './styles.css';

type Scope = 'all' | 'installed';
type Sort = 'recent' | 'alphabetical' | 'installed';
type Layout = 'grid' | 'list';
type Toast = { text: string; kind: 'success' | 'error'; steamAction?: boolean };

const number = new Intl.NumberFormat();

function Avatar({ account, index, small = false }: { account: Account; index: number; small?: boolean }) {
  const initials = Array.from(account.name.trim()).slice(0, 2).join('').toUpperCase();
  return <span className={`avatar avatar-${index % 4}${small ? ' avatar-small' : ''}`} aria-hidden="true">{initials}</span>;
}

function ClientMark({ client }: { client: Client }) {
  return <span className={`client-mark client-${client}`} aria-hidden="true">{clients[client].mark}</span>;
}

function Art({ game, hero = false }: { game: Game; hero?: boolean }) {
  const art = hero ? 'library_hero.jpg' : 'library_600x900.jpg';
  const artworkId = game.artworkAppId ?? game.appId;
  const cached = hero ? game.artwork?.hero : game.artwork?.capsule;
  const urls = [cached && convertFileSrc(cached),
    artworkId && `${artworkBase}/${artworkId}/${art}`,
    artworkId && `${artworkBase}/${artworkId}/header.jpg`];
  const [failed, setFailed] = useState<string[]>([]);
  const source = urls.find(url => typeof url === 'string' && !failed.includes(url));
  const hue = artworkId ? (artworkId * 29) % 360 : undefined;
  return (
    <div className={`art client-${game.client} ${hero ? 'art-hero' : ''}`} style={{ '--art-hue': hue } as CSSProperties} aria-hidden="true">
      {source
        ? <img key={source} src={source} alt="" loading={hero ? 'eager' : 'lazy'} draggable={false} onError={() => setFailed(previous => [...previous, source])} />
        : <div className="art-placeholder"><Gamepad2 size={hero ? 65 : 42} strokeWidth={1.35} /><span>{clients[game.client].name}</span></div>}
    </div>
  );
}

function downloadText(download: SteamDownload) {
  if (download.paused) return download.percent === null ? 'Download paused' : `Download paused · ${download.percent}%`;
  if (download.percent === null) return 'Preparing update';
  if (download.percent >= 100) return 'Finishing update';
  return `Downloading ${download.percent}%`;
}

function DownloadProgress({ download }: { download: SteamDownload }) {
  return <span className="game-download">
    <span>{downloadText(download)}</span>
    <progress aria-label="Steam download progress" max={100} value={download.percent ?? undefined} />
  </span>;
}

function LibrarySettings({ data, demo, close, refresh, exitDemo }: {
  data: Snapshot; demo: boolean; close: () => void; refresh: () => Promise<void>; exitDemo: () => void;
}) {
  const [tab, setTab] = useState<'sync' | 'import'>('sync');
  const [accountId, setAccountId] = useState(data.currentAccountId ?? data.accounts[0]?.id ?? '');
  const [key, setKey] = useState('');
  const [input, setInput] = useState('');
  const [busy, setBusy] = useState(false);
  const [message, setMessage] = useState<Toast>();

  async function submit(all: boolean) {
    setBusy(true);
    setMessage(undefined);
    try {
      if (demo) {
        setMessage({ kind: 'success', text: 'Your sample library is up to date.' });
        return;
      }
      if (tab === 'import') {
        const count = await libraryApi.import(accountId, input);
        setInput('');
        setMessage({ kind: 'success', text: `Imported ${count} ${count === 1 ? 'game' : 'games'}.` });
      } else {
        const accounts = all ? data.accounts : data.accounts.filter(account => account.id === accountId);
        const results = await Promise.all(accounts.map(async account => {
          try {
            return { count: await libraryApi.sync(account.id, key), error: null };
          } catch (error) {
            return { count: 0, error: `${account.name} — ${errorText(error)}` };
          }
        }));
        const failures = results.flatMap(result => result.error ? [result.error] : []);
        const successful = results.length - failures.length;
        const count = results.reduce((sum, result) => sum + result.count, 0);
        setMessage({ kind: failures.length ? 'error' : 'success', text: [
          ...(successful ? [`Synced ${count} ${count === 1 ? 'game' : 'games'} from ${successful} ${successful === 1 ? 'account' : 'accounts'}.`] : []),
          ...failures,
        ].join('\n') });
      }
      await refresh();
    } catch (error) {
      setMessage({ kind: 'error', text: errorText(error) });
    } finally {
      setBusy(false);
    }
  }

  async function open(destination: 'steam' | 'download' | 'api-key') {
    try {
      await (destination === 'steam' ? libraryApi.openSteam() : libraryApi.openPage(destination));
    } catch (error) {
      setMessage({ kind: 'error', text: errorText(error) });
    }
  }

  return <Modal label="Library settings" dismiss={busy ? undefined : close}>
    <div className="modal-heading">
      <div className="modal-icon"><Settings size={22} /></div>
      <button className="icon-button" onClick={close} disabled={busy} aria-label="Close settings"><X size={18} /></button>
    </div>
    <h2>Library settings</h2>
    <p className="modal-copy">Sync your Steam accounts to add uninstalled games. Game Relay discovers installed games from your other supported clients automatically.</p>
    {data.accounts.length > 0 ? <>
      <div className="settings-accounts">
        {data.accounts.map((account, index) => <div className="settings-account" key={account.id}>
          <Avatar account={account} index={index} />
          <span>{account.name}</span>
          <small>{account.synced ? 'Synced' : account.remembered ? 'Local library' : 'Sign-in required'}</small>
        </div>)}
      </div>
      <div className="settings-tabs" aria-label="Import method">
        <button type="button" aria-pressed={tab === 'sync'} disabled={busy} onClick={() => { setTab('sync'); setMessage(undefined); }}>Steam sync</button>
        <button type="button" aria-pressed={tab === 'import'} disabled={busy} onClick={() => { setTab('import'); setMessage(undefined); }}>Manual import</button>
      </div>
      <form onSubmit={event => { event.preventDefault(); void submit(false); }}>
        <label className="field">Steam account
          <select value={accountId} disabled={busy} onChange={event => setAccountId(event.target.value)}>
            {data.accounts.map(account => <option key={account.id} value={account.id}>{account.name}</option>)}
          </select>
        </label>
        {tab === 'sync' ? <label className="field">Steam Web API key
          <input type="password" value={key} placeholder={demo ? 'Optional in preview' : 'Enter your 32-character key'} autoComplete="off" spellCheck={false} onChange={event => setKey(event.target.value)} disabled={busy} required={!demo} />
          <span className="field-hint">Steam decides which libraries a key can read. Game Relay keeps the key in this dialog only.</span>
        </label> : <label className="field">Steam App IDs
          <textarea value={input} onChange={event => setInput(event.target.value)} placeholder={'1145360, Hades\n367520, Hollow Knight'} disabled={busy} required={!demo} rows={4} />
          <span className="field-hint">Enter one App ID per line. Add a comma and the title to name a game.</span>
        </label>}
        <div className="modal-actions">
          <button className="button primary" type="submit" disabled={busy}>{busy ? <LoaderCircle className="spin" size={16} /> : <CloudDownload size={16} />}{tab === 'sync' ? 'Sync library' : 'Import games'}</button>
          {tab === 'sync' && data.accounts.length > 1 && <button className="button secondary" type="button" disabled={busy || (!demo && !key.trim())} onClick={() => void submit(true)}>Sync all accounts</button>}
          {tab === 'sync' && <button className="text-button" type="button" onClick={() => void open('api-key')}>Get API key <ArrowUpRight size={14} /></button>}
        </div>
      </form>
    </> : <div className="settings-empty">
      <p>{data.steamFound ? 'Open Steam and sign in to each account with Remember me selected. Then refresh Game Relay.' : 'Install the Steam desktop app and sign in to make your accounts available in Game Relay.'}</p>
      <button className="button primary" onClick={() => void open(data.steamFound ? 'steam' : 'download')}>{data.steamFound ? 'Open Steam' : 'Get Steam'}<ExternalLink size={15} /></button>
    </div>}
    {message && <p className={`settings-message ${message.kind}`} role="status">{message.text}</p>}
    {!demo && data.steamFound && data.accounts.length > 0 && <button className="text-button exit-preview" onClick={() => void open('steam')} disabled={busy}>Open Steam to add an account <ArrowUpRight size={14} /></button>}
    {demo && desktop && <button className="text-button exit-preview" onClick={exitDemo} disabled={busy}>Exit preview <ArrowUpRight size={14} /></button>}
  </Modal>;
}

function App() {
  const [data, setData] = useState(desktop ? emptySnapshot : demoSnapshot);
  const [demo, setDemo] = useState(!desktop);
  const [scope, setScope] = useState<Scope>('all');
  const [selected, setSelected] = useState<string>();
  const [client, setClient] = useState<Client>();
  const [sort, setSort] = useState<Sort>('recent');
  const [layout, setLayout] = useState<Layout>('grid');
  const [query, setQuery] = useState('');
  const [refreshing, setRefreshing] = useState(false);
  const [ready, setReady] = useState(!desktop);
  const [settings, setSettings] = useState(false);
  const [saveVault, setSaveVault] = useState<{ gameName?: string }>();
  const [mobileNav, setMobileNav] = useState(false);
  const [loading, setLoading] = useState<Game>();
  const [progress, setProgress] = useState(1);
  const [toast, setToast] = useState<Toast>();
  const search = useRef<HTMLInputElement>(null);
  const launchBusy = useRef<string | null>(null);
  const readVersion = useRef(0);
  const eventVersion = useRef(0);
  const gameStatus = useRef(new Map<number, { version: number; status: SteamGameStatus }>());
  const gameArtwork = useRef(new Map<number, SteamArtwork>());

  const refresh = useCallback(async (visible = false) => {
    if (demo) return;
    const version = ++readVersion.current;
    const eventsAtStart = eventVersion.current;
    if (visible) setRefreshing(true);
    try {
      const latest = await libraryApi.snapshot();
      if (version !== readVersion.current) return;
      setData({ ...latest, games: latest.games.map(game => {
        if (game.appId === null) return game;
        const update = gameStatus.current.get(game.appId);
        const art = gameArtwork.current.get(game.appId);
        return {
          ...game,
          ...(update && update.version > eventsAtStart && update.status),
          artwork: art ?? game.artwork,
        };
      }) });
      setSelected(id => latest.accounts.some(account => account.id === id) ? id : undefined);
      setClient(current => current && latest.clients.includes(current) ? current : undefined);
    } catch (error) {
      if (version === readVersion.current) setToast({ text: errorText(error), kind: 'error' });
    } finally {
      if (version === readVersion.current) { setRefreshing(false); setReady(true); }
    }
  }, [demo]);

  useEffect(() => {
    void refresh();
    const onFocus = () => { if (!launchBusy.current) void refresh(); };
    window.addEventListener('focus', onFocus);
    return () => window.removeEventListener('focus', onFocus);
  }, [refresh]);

  useEffect(() => {
    if (!desktop || demo) return;
    const listeners = [
      listen<{ gameId: string; stage: number }>('launch-progress', ({ payload }) => {
        if (launchBusy.current === payload.gameId) setProgress(payload.stage);
      }),
      listen<SteamGameStatus>('steam-game-status', ({ payload }) => {
        gameStatus.current.set(payload.appId, { version: ++eventVersion.current, status: payload });
        setData(current => ({ ...current, games: current.games.map(game => game.appId === payload.appId ? { ...game, ...payload } : game) }));
      }),
      listen<{ appId: number; artwork: SteamArtwork }>('steam-artwork-ready', ({ payload }) => {
        gameArtwork.current.set(payload.appId, payload.artwork);
        setData(current => ({ ...current, games: current.games.map(game => game.appId === payload.appId ? { ...game, artwork: payload.artwork } : game) }));
      }),
      listen<{ appId: number; openedSteam: boolean }>('steam-session-prompt', ({ payload }) => {
        setToast({
          kind: 'error',
          text: payload.openedSteam ? 'Steam was opened so you can check for a sign-in or launch prompt.' : 'Open Steam to check for a sign-in or launch prompt.',
          steamAction: !payload.openedSteam,
        });
      }),
    ];
    return () => { for (const stop of listeners) void stop.then(unlisten => unlisten()).catch(() => {}); };
  }, [demo]);

  useEffect(() => {
    function keyboard(event: KeyboardEvent) {
      const typing = event.target instanceof HTMLElement && /^(INPUT|TEXTAREA|SELECT)$/.test(event.target.tagName);
      if (!settings && !saveVault && !launchBusy.current && (((event.ctrlKey || event.metaKey) && event.key.toLowerCase() === 'k') || (!typing && event.key === '/'))) {
        event.preventDefault();
        search.current?.focus();
      }
    }
    window.addEventListener('keydown', keyboard);
    return () => window.removeEventListener('keydown', keyboard);
  }, [settings, saveVault]);

  useEffect(() => {
    if (!toast || toast.kind === 'error') return;
    const timeout = window.setTimeout(() => setToast(undefined), 4600);
    return () => window.clearTimeout(timeout);
  }, [toast]);

  const active = data.accounts.find(account => account.id === data.currentAccountId);
  const account = data.accounts.find(account => account.id === selected);
  const installedCount = data.games.filter(game => game.installed).length;
  const clientCounts = data.games.reduce<Partial<Record<Client, number>>>((counts, game) => {
    counts[game.client] = (counts[game.client] ?? 0) + 1;
    return counts;
  }, {});
  const clientCount = Object.keys(clientCounts).length;
  const games = data.games.filter(game => (scope !== 'installed' || game.installed) && (!client || game.client === client) && (!selected || game.accounts.some(owner => owner.id === selected)));
  const section = account?.name ?? (client ? clients[client].name : scope === 'installed' ? 'Installed' : 'All games');
  const matchesQuery = query.trim().toLowerCase();
  const shown = games.filter(game => !matchesQuery || game.name.toLowerCase().includes(matchesQuery) || (game.appId !== null && String(game.appId) === matchesQuery));
  shown.sort((left, right) => {
    if (sort === 'recent' && left.lastPlayed !== right.lastPlayed) return right.lastPlayed - left.lastPlayed;
    if (sort === 'installed' && left.installed !== right.installed) return Number(right.installed) - Number(left.installed);
    return left.name.localeCompare(right.name);
  });
  const featured = !matchesQuery && !selected && !client && scope === 'all' ? data.games.find(game => game.lastPlayed > 0 && game.installed) : undefined;
  const ownerAccounts = (game: Game) => {
    const owners = data.accounts.filter(account => game.accounts.some(owner => owner.id === account.id));
    return [...owners].sort((left, right) => Number(right.id === active?.id) - Number(left.id === active?.id));
  };

  async function launch(game: Game) {
    if (launchBusy.current) return;
    launchBusy.current = game.id;
    setToast(undefined);
    setProgress(1);
    setLoading(game);
    try {
      if (demo) {
        await new Promise(resolve => setTimeout(resolve, 440));
        setProgress(2);
        await new Promise(resolve => setTimeout(resolve, 480));
        setProgress(3);
        await new Promise(resolve => setTimeout(resolve, 350));
        const owner = ownerAccounts(game)[0];
        if (owner) setData(current => ({ ...current, currentAccountId: owner.id }));
        setToast({ text: `${game.name} · ${game.installed ? 'launch' : 'install'} preview complete`, kind: 'success' });
      } else {
        const result = await libraryApi.launch(game.id);
        if (result.accountId) {
          setData(current => ({ ...current, currentAccountId: result.accountId, steamRunning: true }));
          void refresh();
        }
        const action = result.installed ? 'Launch' : 'Install request';
        setToast({ text: `${action} sent to ${clients[game.client].name} for ${game.name}`, kind: 'success' });
      }
    } catch (error) {
      setToast({ text: errorText(error), kind: 'error', steamAction: game.client === 'steam' && data.steamFound });
      void refresh();
    } finally {
      setLoading(undefined);
      launchBusy.current = null;
    }
  }

  function navigate(nextScope: Scope, id?: string, nextClient?: Client) {
    setScope(nextScope);
    setSelected(id);
    setClient(nextClient);
    setQuery('');
    setMobileNav(false);
  }

  function toggleDemo(value: boolean) {
    readVersion.current++;
    setData(value ? demoSnapshot : emptySnapshot);
    setDemo(value);
    setSettings(false);
    setToast(undefined);
    navigate('all');
  }

  async function openSteam() {
    try { await libraryApi.openSteam(); }
    catch (error) { setToast({ text: errorText(error), kind: 'error' }); }
  }

  return <div className="app-shell">
    <aside className={`sidebar${mobileNav ? ' mobile-open' : ''}`}>
      <button className="brand" onClick={() => navigate('all')} aria-label="Game Relay home">
        <img className="brand-mark" src={brandIcon} alt="" />
        <span className="brand-copy"><strong>Game Relay</strong></span>
      </button>
      <nav aria-label="Library navigation" className="navigation">
        <p className="nav-heading">LIBRARY</p>
        <button className={`nav-item${scope === 'all' && !selected && !client ? ' selected' : ''}`} aria-pressed={scope === 'all' && !selected && !client} onClick={() => navigate('all')} title="All games">
          <LibraryBig size={17} /><span className="nav-label">All games</span><small>{number.format(data.games.length)}</small>
        </button>
        <button className={`nav-item${scope === 'installed' ? ' selected' : ''}`} aria-pressed={scope === 'installed'} onClick={() => navigate('installed')} title="Installed">
          <HardDrive size={17} /><span className="nav-label">Installed</span><small>{number.format(installedCount)}</small>
        </button>
        <button className="nav-item" onClick={() => { setSaveVault({}); setMobileNav(false); }} title="Save Vault">
          <Archive size={17} /><span className="nav-label">Save Vault</span>
        </button>
        <div className="account-navigation client-navigation">
          <p className="nav-heading">CLIENTS</p>
          {data.clients.map(source => <button className={`nav-item${client === source ? ' selected' : ''}`} key={source}
            aria-pressed={client === source} onClick={() => navigate('all', undefined, source)} title={clients[source].name}>
            <ClientMark client={source} /><span className="nav-label">{clients[source].name}</span><small>{clientCounts[source] ?? 0}</small>
          </button>)}
        </div>
        <div className="account-navigation">
          <div className="account-heading"><p className="nav-heading">STEAM ACCOUNTS</p><button className="tiny-button" title="Library settings" aria-label="Manage Steam accounts" onClick={() => setSettings(true)}><Plus size={15} /></button></div>
          {data.accounts.map((profile, index) => <button className={`account-item${selected === profile.id ? ' selected' : ''}`} key={profile.id}
            aria-pressed={selected === profile.id} title={profile.name} onClick={() => navigate('all', profile.id)}>
            <Avatar account={profile} index={index} />
            <span className="account-text"><strong>{profile.name}</strong><small>{profile.id === active?.id ? 'Current account' : profile.remembered ? 'Saved account' : 'Sign-in needed'}</small></span>
            {profile.id === active?.id && <span className="active-dot" aria-hidden="true" />}
          </button>)}
          {!data.accounts.length && <button className="nav-item add-account" onClick={() => setSettings(true)}><Plus size={17} /><span className="nav-label">Set up Steam</span></button>}
        </div>
      </nav>
      <div className="sidebar-bottom">
        <button className="nav-item settings-link" onClick={() => setSettings(true)} title="Library settings"><Settings size={18} /><span className="nav-label">Library settings</span></button>
        {demo && <div className="preview-label"><span /> <span>Preview mode</span></div>}
      </div>
    </aside>
    {mobileNav && <button className="mobile-scrim" onClick={() => setMobileNav(false)} aria-label="Close navigation" />}
    <main className="workspace">
      <header className="topbar">
        <button className="icon-button mobile-menu" onClick={() => setMobileNav(!mobileNav)} aria-label="Open navigation"><Menu size={20} /></button>
        <div className="breadcrumbs"><span>Library</span><span className="crumb-slash">/</span><strong>{section}</strong></div>
        <div className="top-actions">
          <label className="search-box"><Search size={17} /><input ref={search} value={query} onChange={event => setQuery(event.target.value)} onKeyDown={event => { if (event.key === 'Escape') setQuery(''); }} placeholder="Search games…" aria-label="Search games" />
            {query ? <button className="tiny-button" aria-label="Clear search" onClick={() => { setQuery(''); search.current?.focus(); }}><X size={15} /></button> : <kbd>{navigator.platform.toLowerCase().includes('mac') ? '⌘' : 'Ctrl'} K</kbd>}
          </label>
          <button className="icon-button refresh" onClick={() => demo ? setToast({ kind: 'success', text: 'Your sample library is up to date.' }) : void refresh(true)} title="Refresh library" aria-label="Refresh library" disabled={refreshing}><RefreshCw size={17} className={refreshing ? 'spin' : ''} /></button>
        </div>
      </header>
      <div className="content">
        <div className="page-heading">
          <div><h1>{account || client ? section : scope === 'installed' ? 'Installed games' : 'Game library'}</h1>
            <p>{number.format(games.length)} {games.length === 1 ? 'game' : 'games'}{!client && !account && scope === 'all' && clientCount > 0 ? ` across ${clientCount} ${clientCount === 1 ? 'client' : 'clients'}` : ''}</p>
          </div>
          {(client === 'steam' || account) && <div className={`steam-status${data.steamRunning ? ' online' : ''}`}><span />{data.steamRunning ? 'Steam running' : data.steamFound ? 'Steam closed' : 'Steam unavailable'}</div>}
        </div>
        {data.notice && <p className="library-notice" role="status"><CircleAlert size={16} />{data.notice}</p>}
        {featured && <section className="hero" aria-label={`Continue playing ${featured.name}`}>
          <Art key={featured.id} game={featured} hero />
          <div className="hero-shade" />
          <div className="hero-content">
            <span className="hero-kicker"><span />LAST PLAYED</span>
            <h2>{featured.name}</h2>
            <p><ClientMark client={featured.client} /> {clients[featured.client].name} {ownerAccounts(featured)[0] && <><span className="metadata-dot" /> {ownerAccounts(featured)[0].name}</>}</p>
            <button className="button primary hero-play" onClick={() => void launch(featured)}><Play size={16} fill="currentColor" />Play game</button>
          </div>
        </section>}
        {(ready && !data.accounts.length && !data.games.length && !client && scope === 'all') ? <section className="empty-panel connect">
          <div className="empty-icon"><Gamepad2 size={32} strokeWidth={1.5} /></div>
          <h2>Your library is empty</h2>
          <p>Install a game from a supported client, or add your saved Steam accounts, then refresh your library.</p>
          <div className="empty-actions">
            <button className="button primary" onClick={() => void refresh(true)} disabled={refreshing}><RefreshCw size={16} className={refreshing ? 'spin' : ''} />Refresh library</button>
            <button className="button secondary" onClick={() => toggleDemo(true)}>Explore preview</button>
          </div>
        </section> : <section className="collection" aria-label="Games">
          <div className="collection-header">
            <div className="collection-title"><h2>{matchesQuery ? 'Search results' : scope === 'installed' ? 'On this device' : account ? 'Account games' : 'All games'}</h2><span className="count">{number.format(shown.length)}</span></div>
            <div className="collection-controls">
              <label className="sort-control"><select value={sort} onChange={event => setSort(event.target.value as Sort)} aria-label="Sort games"><option value="recent">Recently played</option><option value="alphabetical">Name A–Z</option><option value="installed">Installed first</option></select><ChevronDown size={14} /></label>
              <div className="layout-control" aria-label="Game layout">
                <button className="tiny-button" aria-pressed={layout === 'grid'} onClick={() => setLayout('grid')} aria-label="Grid view" title="Grid view"><LayoutGrid size={16} /></button>
                <button className="tiny-button" aria-pressed={layout === 'list'} onClick={() => setLayout('list')} aria-label="List view" title="List view"><List size={17} /></button>
              </div>
            </div>
          </div>
          {!ready ? <div className="empty-panel"><LoaderCircle className="spin" size={29} /><h2>Finding installed games</h2></div> : shown.length > 0 ? <div className={`game-grid ${layout === 'list' ? 'game-list' : ''}`}>
            {shown.map(game => {
              const owners = ownerAccounts(game);
              const primary = owners[0];
              const action = game.installed ? 'Play' : 'Install';
              return <div className="game-entry" key={game.id}>
                <button className="game-card" onClick={() => void launch(game)} aria-label={`${action} ${game.name}${game.download ? `, ${downloadText(game.download)}` : ''}`}>
                  <div className="game-art">
                    <Art game={game} />
                    <span className="card-status" title={game.installed ? 'Installed' : 'Not installed'}>{game.installed ? <Check size={13} strokeWidth={2.8} /> : <Download size={13} strokeWidth={2.4} />}</span>
                    <span className="game-action">{game.installed ? <Play size={19} fill="currentColor" /> : <Download size={19} />}</span>
                  </div>
                  <div className="game-details" title={game.name}>
                    <h3>{game.name}</h3>
                    <span className="game-owner">{primary ? <><Avatar account={primary} index={data.accounts.findIndex(profile => profile.id === primary.id)} small /><span title={`${clients[game.client].name} · ${primary.name}`}>{primary.name}</span>{owners.length > 1 && <span className="more-owners" title={owners.slice(1).map(owner => owner.name).join(', ')}>+{owners.length - 1}</span>}</> : <><ClientMark client={game.client} /><span>{clients[game.client].name}</span></>}</span>
                    {game.download && <DownloadProgress download={game.download} />}
                  </div>
                  {layout === 'list' && <span className="row-action">{game.installed ? <Play size={15} /> : <Download size={15} />}{action}</span>}
                </button>
                <button className="icon-button game-saves" title="Manage saves" aria-label={`Manage saves for ${game.name}`} onClick={() => setSaveVault({ gameName: game.name })}>
                  <Archive size={15} />
                </button>
              </div>;
            })}
          </div> : <div className="empty-panel filtered">
            <div className="empty-icon">{matchesQuery ? <Search size={27} /> : <LibraryBig size={27} />}</div>
            <h2>{matchesQuery ? 'No games match your search' : scope === 'installed' ? 'No games installed' : 'No games in this library yet'}</h2>
            <p>{matchesQuery ? 'Try a different name or Steam App ID.' : scope === 'installed' ? 'Browse all games to find something to install.' : client && client !== 'steam' ? `Install a game with ${clients[client].name}, then refresh the library.` : 'Sync a Steam library or import games by App ID.'}</p>
            {matchesQuery ? <button className="button secondary" onClick={() => setQuery('')}>Clear search</button> : scope === 'installed' ? <button className="button secondary" onClick={() => navigate('all')}>Show all games</button> : client && client !== 'steam' ? <button className="button secondary" onClick={() => void refresh(true)} disabled={refreshing}>Refresh library</button> : <button className="button primary" onClick={() => setSettings(true)}>Library settings</button>}
          </div>}
        </section>}
      </div>
    </main>
    {settings && <LibrarySettings data={data} demo={demo} close={() => setSettings(false)} refresh={() => refresh(true)} exitDemo={() => toggleDemo(false)} />}
    {saveVault && <SaveVault gameName={saveVault.gameName} demo={demo} close={() => setSaveVault(undefined)} />}
    {loading && <Modal label={`Loading ${loading.name}`} className="launch-modal">
      <Art key={loading.id} game={loading} hero />
      <div className="launch-shade" />
      <div className="launch-content" role="status" aria-live="polite">
        <LoaderCircle size={30} className="spin" />
        <p>{loading.installed ? 'Loading game' : 'Opening Steam installer'}</p>
        <h2>{loading.name}</h2>
        <div className="progress-bar" aria-hidden="true"><span style={{ width: `${[0, 26, 60, 96][progress]}%` }} /></div>
      </div>
    </Modal>}
    {toast && <div className={`toast ${toast.kind}`} role={toast.kind === 'error' ? 'alert' : 'status'}>
      {toast.kind === 'error' ? <CircleAlert size={19} /> : <Check size={19} />}
      <div>{toast.text}{toast.steamAction && <button className="text-button" onClick={() => void openSteam()}>Open Steam <ArrowUpRight size={14} /></button>}</div>
      <button className="tiny-button" onClick={() => setToast(undefined)} aria-label="Dismiss notification"><X size={17} /></button>
    </div>}
  </div>;
}

createRoot(document.getElementById('root')!).render(<StrictMode><App /></StrictMode>);
