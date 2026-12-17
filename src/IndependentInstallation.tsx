// Game Relay is unofficial. Authorized use only. No piracy or DRM circumvention. See DISCLAIMER.md.
import { useEffect, useRef, useState } from 'react';
import { Download, FolderOpen, LoaderCircle, Pause, RefreshCw, X } from 'lucide-react';
import { errorText, independentApi, type Account, type ContentPlan, type IndependentContentStatus } from './model';

const size = new Intl.NumberFormat(undefined, { maximumFractionDigits: 1 });
function diskSize(bytes: number) {
  if (bytes >= 1024 ** 3) return `${size.format(bytes / 1024 ** 3)} GB`;
  if (bytes >= 1024 ** 2) return `${size.format(bytes / 1024 ** 2)} MB`;
  return `${size.format(bytes / 1024)} KB`;
}

export function IndependentInstallation({ appId, accounts, owners, status, changeStatus, connect }: {
  appId: number;
  accounts: Account[];
  owners: string[];
  status?: IndependentContentStatus | null;
  changeStatus: (status: IndependentContentStatus) => void;
  connect: () => void;
}) {
  const readyAccounts = accounts.filter(account => account.relayConnected && !account.needsLogin);
  const [accountId, setAccountId] = useState('');
  const [inspection, setInspection] = useState<{ accountId: string; plan: ContentPlan }>();
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState('');
  const latest = useRef(changeStatus);
  const latestStatus = useRef(status);
  latest.current = changeStatus;
  latestStatus.current = status;

  const pendingId = status?.pendingAccountId;
  const selected = pendingId ?? (readyAccounts.some(account => account.id === accountId) ? accountId
    : readyAccounts.find(account => owners.includes(account.id))?.id ?? readyAccounts[0]?.id ?? '');
  const usable = readyAccounts.some(account => account.id === selected);
  const plan = inspection?.accountId === selected ? inspection.plan : undefined;
  const installed = status?.installed;
  const phase = status?.phase;
  const transferring = phase === 'checking' || phase === 'downloading';
  const stopping = phase === 'pausing' || phase === 'cancelling';
  const unavailable = busy || transferring || stopping;
  const updateAvailable = installed && plan && (plan.build !== installed.build ||
    plan.depots.length !== installed.depots.length ||
    plan.depots.some(next => !installed.depots.some(current => current.id === next.id && current.manifest === next.manifest)));

  useEffect(() => {
    let active = true;
    const initial = latestStatus.current;
    void independentApi.status(appId).then(next => {
      if (active && latestStatus.current === initial) latest.current(next);
    }).catch(failure => {
      if (active) setError(errorText(failure));
    });
    return () => { active = false; };
  }, [appId]);

  async function run(action: () => Promise<void>) {
    setBusy(true);
    setError('');
    try { await action(); }
    catch (failure) { setError(errorText(failure)); }
    finally { setBusy(false); }
  }

  function inspect() {
    setInspection(undefined);
    return run(async () => {
      const plan = await independentApi.check(appId, selected);
      setInspection({ accountId: selected, plan });
    });
  }

  function start() {
    return run(async () => {
      await independentApi.start(appId, selected);
      setInspection(undefined);
    });
  }

  function stop(action: 'pause' | 'cancel') {
    return run(async () => {
      await independentApi.stop(appId, action);
      if (action === 'cancel') setInspection(undefined);
    });
  }

  return <section className="independent-installation" aria-label="Independent installation">
    <h3>Independent installation</h3>
    {installed ? <p className="modal-copy">Installed independently · build {installed.build} · {diskSize(installed.bytes)}</p>
      : <p className="modal-copy">Download entitled game files to Game Relay’s own folder. Launcherless play depends on the game’s separate Silent compatibility.</p>}
    {installed && <button className="text-button" disabled={busy} onClick={() => void run(() => independentApi.open(appId))}>
      <FolderOpen size={15} />Open independent installation
    </button>}
    {readyAccounts.length > 0 && (!pendingId || usable) ? <label className="field">Steam account for download
      <select value={selected} disabled={unavailable || Boolean(pendingId)} onChange={event => {
        setAccountId(event.target.value);
        setInspection(undefined);
        setError('');
      }}>
        {readyAccounts.map(account => <option key={account.id} value={account.id}>{account.name}{owners.includes(account.id) ? ' · In library' : ''}</option>)}
      </select>
    </label> : <button className="text-button" disabled={unavailable} onClick={connect}>Connect a Steam account</button>}
    {plan && !pendingId && <div className="content-plan">
      <p className="modal-copy">{installed && !updateAvailable ? 'The installed build is current.' : `Available · build ${plan.build} · ${diskSize(plan.bytes)} on disk`}</p>
      <details>
        <summary>Steam confirmed {plan.packages.length} {plan.packages.length === 1 ? 'license' : 'licenses'} · {plan.depots.length} {plan.depots.length === 1 ? 'depot' : 'depots'}</summary>
        <ul>{plan.depots.map(depot => <li key={depot.id}>Depot {depot.id} · manifest {depot.manifest}</li>)}</ul>
      </details>
    </div>}
    {transferring || stopping ? <div className="vault-status" role="status">
      <LoaderCircle size={15} className="spin" />
      {phase === 'checking' ? 'Checking licenses and manifests…' : phase === 'pausing' ? 'Pausing…' : phase === 'cancelling' ? 'Cancelling…'
        : status?.total ? `${diskSize(status.bytes)} of ${diskSize(status.total)} verified` : 'Preparing download…'}
    </div> : phase === 'paused' ? <p className="vault-status" role="status">Download paused. Resume to recheck Steam access and continue.</p> : null}
    {phase === 'downloading' && status && status.total > 0 && <progress aria-label="Independent download progress" value={status.bytes} max={status.total} />}
    {pendingId && !usable && !unavailable && <p className="modal-copy">Reconnect the account that started this download, or cancel before choosing another account.</p>}
    <div className="modal-actions">
      {transferring && <button className="button secondary" disabled={busy} onClick={() => void stop('pause')}><Pause size={14} />Pause</button>}
      {pendingId && !stopping && <button className="button secondary" disabled={busy} onClick={() => void stop('cancel')}><X size={15} />Cancel download</button>}
      {pendingId && !transferring && !stopping && <button className="button primary" disabled={!usable || busy} onClick={() => void start()}><Download size={15} />Resume</button>}
      {!pendingId && usable && <button className="button secondary" disabled={unavailable} onClick={() => void inspect()}>
        {busy ? <LoaderCircle className="spin" size={15} /> : <RefreshCw size={15} />}{installed ? 'Check for updates' : 'Check download availability'}
      </button>}
      {!pendingId && plan && (!installed || updateAvailable) && <button className="button primary" disabled={!usable || unavailable} onClick={() => void start()}>
        <Download size={15} />{installed ? 'Download update' : 'Download game'}
      </button>}
    </div>
    {(error || status?.error) && <p className="settings-message error" role="alert">{error || status?.error}</p>}
  </section>;
}
