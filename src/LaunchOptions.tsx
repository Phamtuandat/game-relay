// Game Relay is unofficial. Authorized use only. No piracy or DRM circumvention. See DISCLAIMER.md.
import { useEffect, useState } from 'react';
import { Archive, ExternalLink, FolderOpen, LoaderCircle, SlidersHorizontal, X } from 'lucide-react';
import { Modal } from './Modal';
import { IndependentInstallation } from './IndependentInstallation';
import { errorText, libraryApi, type Account, type IndependentContentStatus, type LaunchMode, type LaunchOptions as Options } from './model';

export function LaunchOptions({ appId, gameName, close, changeMode, openSaves, accounts, owners, content, changeContent, connect, nativeInstall }: {
  appId: number;
  gameName: string;
  close: () => void;
  changeMode: (mode: LaunchMode) => void;
  openSaves: () => void;
  accounts: Account[];
  owners: string[];
  content?: IndependentContentStatus | null;
  changeContent: (status: IndependentContentStatus) => void;
  connect: () => void;
  nativeInstall?: () => void;
}) {
  const [options, setOptions] = useState<Options>();
  const [busy, setBusy] = useState(true);
  const [error, setError] = useState('');

  useEffect(() => {
    let active = true;
    void libraryApi.launchOptions(appId).then(view => {
      if (active) setOptions(view);
    }).catch(failure => {
      if (active) setError(errorText(failure));
    }).finally(() => {
      if (active) setBusy(false);
    });
    return () => { active = false; };
  }, [appId]);

  async function update(request: () => Promise<Options | null>) {
    setBusy(true);
    setError('');
    try {
      const next = await request();
      if (next) {
        setOptions(next);
        changeMode(next.mode);
      }
    } catch (failure) {
      setError(errorText(failure));
    } finally {
      setBusy(false);
    }
  }

  function select(mode: LaunchMode) {
    return update(() => libraryApi.setLaunchMode(appId, mode));
  }

  return <Modal label={`Launch options for ${gameName}`} dismiss={() => { if (!busy) close(); }}>
    <div className="modal-heading">
      <div>
        <div className="modal-icon"><SlidersHorizontal size={21} /></div>
        <h2>Launch options</h2>
      </div>
      <button className="icon-button" disabled={busy} onClick={close} title="Close launch options" aria-label="Close launch options"><X size={18} /></button>
    </div>
    <p className="modal-copy">{gameName}</p>
    {options && <>
      <div className="settings-tabs" role="group" aria-label="Preferred launch mode">
        <button disabled={busy} aria-pressed={options.mode === 'nativeSteam'} onClick={() => void select('nativeSteam')}>Native Steam</button>
        <button disabled={busy || Boolean(options.silentUnavailable)} aria-pressed={options.mode === 'silent'} onClick={() => void select('silent')}>Silent</button>
      </div>
      <p className="modal-copy">{options.silentUnavailable ?? (options.mode === 'silent'
        ? 'Silent opens the standalone game with its own settings and saves.'
        : 'Native Steam uses your Steam account and handles installs, updates, and launch.')}</p>
      {nativeInstall && <button className="text-button" type="button" disabled={busy} onClick={nativeInstall}>Install with Native Steam</button>}
      {options.setup && <>
        {options.standalone && <p className="vault-path">{options.standalone}</p>}
        <div className="modal-actions">
          <button className="button secondary" disabled={busy} onClick={() => void update(() => libraryApi.chooseStandalone(appId))}>
            <FolderOpen size={15} />Use standalone build
          </button>
          {options.standalone && <button className="button secondary" disabled={busy} onClick={openSaves}><Archive size={15} />Silent saves</button>}
        </div>
        <p className="modal-copy">Extract the official OpenTTD 15.3 {options.setup.archive} archive and choose {options.setup.executable}.</p>
        <button className="text-button" disabled={busy} onClick={() => void libraryApi.openPage('openttd').catch(failure => setError(errorText(failure)))}>
          OpenTTD downloads <ExternalLink size={13} />
        </button>
      </>}
    </>}
    <IndependentInstallation appId={appId} accounts={accounts} owners={owners} status={content} changeStatus={changeContent} connect={connect} />
    {busy && <p className="vault-status" role="status"><LoaderCircle size={15} className="spin" />Updating launch options…</p>}
    {error && <div className="settings-message error" role="alert">{error}</div>}
  </Modal>;
}
