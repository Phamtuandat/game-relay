import { useCallback, useEffect, useRef, useState } from 'react';
import { Channel, invoke } from '@tauri-apps/api/core';
import { Download, LoaderCircle } from 'lucide-react';
import { Modal } from './Modal';
import { errorText } from './model';

type Availability = { kind: 'managed' | 'current' } | { kind: 'available'; version: string };

export function AppUpdate() {
  const [availability, setAvailability] = useState<Availability>();
  const [open, setOpen] = useState(false);
  const [busy, setBusy] = useState<'checking' | 'installing'>();
  const [progress, setProgress] = useState<number>();
  const [error, setError] = useState<string>();
  const [ready, setReady] = useState(false);
  const checking = useRef(false);
  const checked = useRef(false);

  const check = useCallback(async (showError = false) => {
    if (checking.current) return;
    checking.current = true;
    checked.current = true;
    setBusy('checking');
    setError(undefined);
    try {
      setAvailability(await invoke<Availability>('check_app_update'));
    } catch (failure) {
      setAvailability(undefined);
      if (showError) setError(errorText(failure));
    } finally {
      checking.current = false;
      setBusy(undefined);
      setReady(true);
    }
  }, []);

  useEffect(() => {
    const timer = window.setTimeout(() => { if (!checked.current) void check(); }, 1500);
    return () => window.clearTimeout(timer);
  }, [check]);

  async function install(version: string) {
    setBusy('installing');
    setProgress(undefined);
    setError(undefined);
    const channel = new Channel<number>(setProgress);
    try {
      await invoke('install_app_update', { version, progress: channel });
    } catch (failure) {
      setBusy(undefined);
      setError(errorText(failure));
    }
  }

  if (!ready || availability?.kind === 'managed') return null;
  const version = availability?.kind === 'available' ? availability.version : undefined;
  const buttonLabel = version ? 'App update available' : 'Check for app updates';
  const installing = busy === 'installing';
  const close = () => setOpen(false);

  return <>
    <button className={version ? 'button primary' : 'icon-button'} title={buttonLabel} aria-label={buttonLabel}
      onClick={() => { setOpen(true); if (!version && !busy) void check(true); }}>
      <Download size={17} />{version && 'Update'}
    </button>
    {open && <Modal label="Game Relay update" dismiss={installing ? undefined : close}>
      <div className="modal-icon"><Download size={22} /></div>
      <h2>{version ? `Game Relay ${version} is available` : 'Game Relay update'}</h2>
      {busy === 'checking' && <p className="vault-status" role="status"><LoaderCircle size={16} className="spin" />Checking for updates…</p>}
      {installing && <div className="game-download" role="status">
        <span>{progress === 100 ? 'Opening the installer…' : 'Downloading the update…'}</span>
        <progress aria-label="App update progress" max={100} value={progress} />
      </div>}
      {!busy && !error && availability && <p className="modal-copy">{version ? 'Game Relay will close to install this update.' : 'Game Relay is up to date.'}</p>}
      {error && <p className="settings-message error" role="alert">{error}</p>}
      {!installing && <div className="modal-actions">
        {version ? <button className="button primary" onClick={() => void install(version)}>Install update</button>
          : error && <button className="button primary" onClick={() => void check(true)}>Try again</button>}
        <button className="button secondary" onClick={close}>{version ? 'Later' : 'Close'}</button>
      </div>}
    </Modal>}
  </>;
}
