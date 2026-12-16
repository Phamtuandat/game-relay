import { invoke, isTauri } from '@tauri-apps/api/core';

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

export interface Game {
  appId: number;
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
  games: Game[];
  notice: string | null;
}

export interface LaunchResult {
  accountId: string;
  installed: boolean;
}

export const desktop = isTauri();
export const artworkBase = 'https://shared.fastly.steamstatic.com/store_item_assets/steam/apps';
export const emptySnapshot: Snapshot = {
  steamFound: false, steamRunning: false, currentAccountId: null, accounts: [], games: [], notice: null,
};

const now = Math.floor(Date.now() / 1000);
const primary = 'preview-nightshift';
const secondary = 'preview-pixelpilot';

function sample(appId: number, name: string, installed: boolean, owners: string[], age?: number): Game {
  const lastPlayed = age === undefined ? 0 : now - age * 86400;
  return { appId, name, installed, lastPlayed, accounts: owners.map(id => ({ id, confirmed: true, lastPlayed })) };
}

export const demoSnapshot: Snapshot = {
  steamFound: true,
  steamRunning: true,
  currentAccountId: primary,
  notice: null,
  accounts: [
    { id: primary, name: 'Nightshift', remembered: true, synced: true },
    { id: secondary, name: 'Pixelpilot', remembered: true, synced: true },
  ],
  games: [
    sample(1145360, 'Hades', true, [primary], 0.08),
    sample(367520, 'Hollow Knight', true, [secondary], 2),
    sample(413150, 'Stardew Valley', true, [primary, secondary], 3),
    sample(504230, 'Celeste', true, [primary], 4),
    sample(588650, 'Dead Cells', false, [secondary], 5),
    sample(620, 'Portal 2', true, [primary], 9),
    sample(250900, 'The Binding of Isaac: Rebirth', false, [secondary]),
    sample(1174180, 'Red Dead Redemption 2', false, [primary]),
  ],
};

export const libraryApi = {
  snapshot: () => invoke<Snapshot>('library_snapshot'),
  launch: (appId: number) => invoke<LaunchResult>('launch_game', { appId }),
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
