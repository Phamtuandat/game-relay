import { invoke, isTauri } from '@tauri-apps/api/core';

export type Client = 'steam' | 'xbox' | 'epic' | 'gog';

export const clients: Record<Client, { name: string; mark: string }> = {
  steam: { name: 'Steam', mark: 'ST' },
  xbox: { name: 'Xbox PC', mark: 'XB' },
  epic: { name: 'Epic Games', mark: 'EP' },
  gog: { name: 'GOG', mark: 'GO' },
};

export interface Account {
  id: string;
  name: string;
  remembered: boolean;
  synced: boolean;
}

interface GameAccount {
  id: string;
  confirmed: boolean;
  lastPlayed: number;
}

export interface Download {
  bytesDownloaded: number;
  bytesToDownload: number;
  percent: number | null;
  paused: boolean;
}

export interface SteamArtwork {
  capsule: string | null;
  hero: string | null;
}

export interface SteamGameStatus {
  appId: number;
  installed: boolean;
  download: Download | null;
}

export interface Game {
  id: string;
  client: Client;
  appId: number | null;
  artworkAppId?: number;
  artwork?: SteamArtwork | null;
  download?: Download | null;
  name: string;
  installed: boolean;
  accounts: GameAccount[];
  lastPlayed: number;
}

export interface Snapshot {
  steamFound: boolean;
  steamRunning: boolean;
  currentAccountId: string | null;
  accounts: Account[];
  clients: Client[];
  games: Game[];
  notice: string | null;
}

export interface LaunchResult {
  accountId: string | null;
  installed: boolean;
}

export const desktop = isTauri();
export const artworkBase = 'https://shared.fastly.steamstatic.com/store_item_assets/steam/apps';
export const emptySnapshot: Snapshot = {
  steamFound: false, steamRunning: false, currentAccountId: null, accounts: [], clients: [], games: [], notice: null,
};

const now = Math.floor(Date.now() / 1000);
const primary = 'preview-nightshift';
const secondary = 'preview-pixelpilot';

function sample(appId: number, name: string, installed: boolean, owners: string[], age?: number): Game {
  const lastPlayed = age === undefined ? 0 : now - age * 86400;
  return { id: `steam:${appId}`, client: 'steam', appId, name, installed, lastPlayed, accounts: owners.map(id => ({ id, confirmed: true, lastPlayed })) };
}

function installedSample(client: Client, artworkAppId: number, name: string, age: number): Game {
  return { id: `${client}:preview-${artworkAppId}`, client, appId: null, artworkAppId, name, installed: true, lastPlayed: now - age * 86400, accounts: [] };
}

export const demoSnapshot: Snapshot = {
  steamFound: true,
  steamRunning: true,
  currentAccountId: primary,
  notice: null,
  clients: ['steam', 'xbox', 'epic', 'gog'],
  accounts: [
    { id: primary, name: 'Nightshift', remembered: true, synced: true },
    { id: secondary, name: 'Pixelpilot', remembered: true, synced: true },
  ],
  games: [
    sample(1145360, 'Hades', true, [primary], 0.08),
    installedSample('xbox', 1551360, 'Forza Horizon 5', 1),
    sample(367520, 'Hollow Knight', true, [secondary], 2),
    installedSample('epic', 870780, 'Control Ultimate Edition', 2.5),
    sample(413150, 'Stardew Valley', true, [primary, secondary], 3),
    installedSample('gog', 632470, 'Disco Elysium', 3.5),
    sample(504230, 'Celeste', true, [primary], 4),
    sample(588650, 'Dead Cells', false, [secondary], 5),
    sample(620, 'Portal 2', true, [primary], 9),
    sample(250900, 'The Binding of Isaac: Rebirth', false, [secondary]),
    sample(1174180, 'Red Dead Redemption 2', false, [primary]),
  ],
};

export const libraryApi = {
  snapshot: () => invoke<Snapshot>('library_snapshot'),
  launch: (gameId: string) => invoke<LaunchResult>('launch_game', { gameId }),
  sync: (accountId: string, apiKey: string) => invoke<number>('sync_library', { accountId, apiKey }),
  import: (accountId: string, input: string) => invoke<number>('import_games', { accountId, input }),
  openSteam: () => invoke<void>('open_steam'),
  openPage: (page: 'download' | 'api-key') => {
    if (desktop) return invoke<void>('open_steam_page', { page });
    const url = page === 'download' ? 'https://store.steampowered.com/about/' : 'https://steamcommunity.com/dev/apikey';
    window.open(url, '_blank', 'noopener,noreferrer');
    return Promise.resolve();
  },
};

export function errorText(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}
