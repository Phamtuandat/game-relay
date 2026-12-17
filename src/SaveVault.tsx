import { useEffect, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { Archive, ChevronDown, File, Folder, HardDrive, LoaderCircle, RotateCcw, X } from 'lucide-react';
import { Modal } from './Modal';
import { errorText } from './model';

type SaveKind = 'file' | 'folder';
type SaveSnapshot = {
  id: string;
  profile: string;
  createdAt: number;
  name: string;
  kind: SaveKind;
  fileCount: number;
  bytes: number;
  recovery: boolean;
};
type Vault = { path: string; custom: boolean; snapshots: SaveSnapshot[]; unreadable: number; recoveryError?: string };
type RestoreTarget = { token: string; path: string; exists: boolean };

const dateFormat = new Intl.DateTimeFormat(undefined, { dateStyle: 'medium', timeStyle: 'short' });
const sizeFormat = new Intl.NumberFormat(undefined, { maximumFractionDigits: 1 });

function formatSize(bytes: number) {
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 ** 2) return `${sizeFormat.format(bytes / 1024)} KB`;
  if (bytes < 1024 ** 3) return `${sizeFormat.format(bytes / 1024 ** 2)} MB`;
  return `${sizeFormat.format(bytes / 1024 ** 3)} GB`;
}

function profilesFrom(vault?: Vault) {
  return [...new Set(vault?.snapshots.map(snapshot => snapshot.profile))].sort((a, b) => a.localeCompare(b));
}

function initialProfile(vault: Vault, gameName: string) {
  const profiles = profilesFrom(vault);
  if (!gameName) return profiles[0] ?? '';
  return profiles.find(name => name.localeCompare(gameName, undefined, { sensitivity: 'accent' }) === 0) ?? '';
}

export function SaveVault({ gameName = '', silentAppId, demo, close }: { gameName?: string; silentAppId?: number; demo: boolean; close: () => void }) {
  const silent = silentAppId !== undefined;
  const profileName = silent ? 'OpenTTD · Silent' : gameName;
  const [vault, setVault] = useState<Vault>();
  const [profile, setProfile] = useState('');
  const [newName, setNewName] = useState(profileName);
  const [busy, setBusy] = useState(demo ? '' : 'Opening Save Vault…');
  const [message, setMessage] = useState<{ text: string; error?: boolean }>();
  const [restore, setRestore] = useState<{ snapshot: SaveSnapshot; target: RestoreTarget }>();
  const profiles = profilesFrom(vault);
  const snapshots = vault?.snapshots.filter(snapshot => snapshot.profile === profile) ?? [];
  const name = silent ? profileName : profile || newName.trim();

  useEffect(() => {
    if (demo) return;
    let active = true;
    void invoke<Vault>('save_vault').then(current => {
      if (!active) return;
      setVault(current);
      setProfile(silent ? profileName : initialProfile(current, profileName));
    }).catch(error => {
      if (active) setMessage({ text: errorText(error), error: true });
    }).finally(() => {
      if (active) setBusy('');
    });
    return () => { active = false; };
  }, [demo, profileName, silent]);

  async function run(label: string, action: () => Promise<void>) {
    setBusy(label);
    setMessage(undefined);
    try {
      await action();
    } catch (error) {
      setMessage({ text: errorText(error), error: true });
    } finally {
      setBusy('');
    }
  }

  function changeFolder(custom: boolean) {
    return run('Opening backup location…', async () => {
      const current = await invoke<Vault | null>('set_save_vault', { custom });
      if (!current) return;
      setVault(current);
      setProfile(silent ? profileName : initialProfile(current, profileName));
      setNewName(profileName);
    });
  }

  function backup(kind: SaveKind) {
    return run('Backing up save…', async () => {
      const snapshot = await invoke<SaveSnapshot | null>('backup_save', { kind, profile: name, silentAppId });
      if (!snapshot) return;
      setVault(current => current && { ...current, snapshots: [snapshot, ...current.snapshots] });
      setProfile(snapshot.profile);
      setMessage({ text: `Backed up ${snapshot.name}.` });
    });
  }

  function chooseTarget(snapshot: SaveSnapshot) {
    return run('Choosing restore location…', async () => {
      const target = await invoke<RestoreTarget | null>('choose_restore_target', { snapshotId: snapshot.id, silentAppId });
      if (target) setRestore({ snapshot, target });
    });
  }

  function restoreSave() {
    if (!restore) return;
    const { snapshot, target } = restore;
    setRestore(undefined);
    return run('Restoring save…', async () => {
      await invoke('restore_save', { token: target.token });
      setMessage({ text: `Restored ${snapshot.name}.` });
      setVault(await invoke<Vault>('save_vault'));
    });
  }

  function dismiss() {
    if (busy) return;
    if (restore) setRestore(undefined);
    else close();
  }

  return <Modal label="Save Vault" className="save-vault" dismiss={dismiss}>
    <div className="modal-heading">
      <div>
        <div className="modal-icon"><Archive size={21} /></div>
        <h2>{silent ? 'Silent saves' : 'Save Vault'}</h2>
      </div>
      <button className="icon-button" title="Close Save Vault" aria-label="Close Save Vault" disabled={Boolean(busy)} onClick={close}><X size={18} /></button>
    </div>
    <p className="modal-copy">{demo
      ? 'Backups and restores are available in the Game Relay desktop app.'
      : silent ? 'OpenTTD has a separate save folder in Silent mode. Close the game to back up or restore it.'
      : 'Close the game before backing up or restoring. Use the same save profile with any compatible installation.'}</p>
    {vault?.recoveryError && <div className="settings-message error" role="alert">{vault.recoveryError}</div>}

    {restore ? <section className="restore-confirmation" aria-label="Confirm restore">
      <h3>Restore {restore.snapshot.name}?</h3>
      <p className="modal-copy">{restore.target.exists
        ? `This will replace the selected ${restore.snapshot.kind}. Game Relay will back up its current contents first.`
        : 'Game Relay will create the save file at the selected location.'}</p>
      <p className="vault-path">{restore.target.path}</p>
      <div className="modal-actions">
        <button className="button primary" onClick={() => void restoreSave()}><RotateCcw size={15} />Restore backup</button>
        <button className="button secondary" autoFocus onClick={() => setRestore(undefined)}>Cancel</button>
      </div>
    </section> : <>
      <details className="vault-location">
        <summary><HardDrive size={15} /><span>Backup location</span><small>{vault?.custom ? 'Custom folder' : vault ? 'This device' : ''}</small><ChevronDown size={15} /></summary>
        {vault && <p className="vault-path">{vault.path}</p>}
        <p className="modal-copy">To open these backups on another computer, choose the same shared folder there.</p>
        <div className="vault-location-actions">
          <button className="button secondary" disabled={demo || Boolean(busy)} onClick={() => void changeFolder(true)}>Choose vault folder</button>
          {(vault?.custom || (!vault && !demo)) && <button className="button secondary" disabled={Boolean(busy)} onClick={() => void changeFolder(false)}>Use local vault</button>}
        </div>
      </details>
      {!silent && <div className="vault-profile">
        <label className="field">Save profile
          <select value={profile} disabled={!vault || Boolean(busy)} onChange={event => { setProfile(event.target.value); setMessage(undefined); }}>
            <option value="">New profile</option>
            {profiles.map(item => <option key={item} value={item}>{item}</option>)}
          </select>
        </label>
        {!profile && <label className="field">Profile name
          <input type="text" maxLength={160} value={newName} placeholder="Game or playthrough name" onChange={event => setNewName(event.target.value)} disabled={!vault || Boolean(busy)} />
        </label>}
      </div>}
      <div className="modal-actions">
        <button className="button primary" disabled={!vault || Boolean(busy) || !name} onClick={() => void backup('folder')}><Folder size={16} />{silent ? 'Back up Silent saves' : 'Back up folder'}</button>
        {!silent && <button className="button secondary" disabled={!vault || Boolean(busy) || !name} onClick={() => void backup('file')}><File size={16} />Back up file</button>}
      </div>
      <section className="vault-history" aria-labelledby="vault-history-heading">
        <h3 id="vault-history-heading">Backup history</h3>
        {snapshots.length ? <ul className="save-snapshots">
          {snapshots.map(snapshot => <li key={snapshot.id}>
            {snapshot.kind === 'folder' ? <Folder size={17} /> : <File size={17} />}
            <div>
              <strong title={snapshot.name}>{snapshot.name}</strong>
              <small>{dateFormat.format(snapshot.createdAt)} · {snapshot.fileCount} {snapshot.fileCount === 1 ? 'file' : 'files'} · {formatSize(snapshot.bytes)}{snapshot.recovery && ' · Before restore'}</small>
            </div>
            <button className="button secondary" disabled={Boolean(busy)} onClick={() => void chooseTarget(snapshot)} aria-label={`Restore ${snapshot.name} from ${dateFormat.format(snapshot.createdAt)}`}>Restore</button>
          </li>)}
        </ul> : <p className="modal-copy">{vault || demo ? 'Backups for this profile will appear here.' : 'Backup history is unavailable.'}</p>}
        {Boolean(vault?.unreadable) && <p className="modal-copy" role="status">{vault?.unreadable} {vault?.unreadable === 1 ? 'backup could' : 'backups could'} not be read.</p>}
      </section>
    </>}
    {busy && <p className="vault-status" role="status"><LoaderCircle size={15} className="spin" />{busy}</p>}
    {message && <div className={`settings-message${message.error ? ' error' : ''}`} role={message.error ? 'alert' : 'status'}>{message.text}</div>}
  </Modal>;
}
