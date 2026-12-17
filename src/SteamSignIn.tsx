// Game Relay is unofficial. Authorized use only. No piracy or DRM circumvention. See DISCLAIMER.md.
import { useEffect, useRef, useState, type FormEvent } from 'react';
import { ArrowLeft, LoaderCircle, QrCode } from 'lucide-react';
import { QRCodeSVG } from 'qrcode.react';
import { errorText, steamAuthApi, type SteamAuthMethod, type SteamAuthProgress } from './model';

export function SteamSignIn({ signedIn, back }: { signedIn: () => void; back: () => void }) {
  const [method, setMethod] = useState<SteamAuthMethod>('qr');
  const [attempt, setAttempt] = useState<string>();
  const [starting, setStarting] = useState(false);
  const [progress, setProgress] = useState<SteamAuthProgress>();
  const [error, setError] = useState('');
  const activeAttempt = useRef<string | undefined>(undefined);
  const mounted = useRef(false);
  const onSignedIn = useRef(signedIn);
  onSignedIn.current = signedIn;

  useEffect(() => {
    mounted.current = true;
    return () => {
      mounted.current = false;
      if (activeAttempt.current) void steamAuthApi.cancel(activeAttempt.current).catch(() => {});
    };
  }, []);

  useEffect(() => {
    if (!attempt) return;
    let stopped = false;
    let timer: number | undefined;
    async function poll(id: string) {
      try {
        const next = await steamAuthApi.progress(id);
        if (stopped) return;
        setProgress(next);
        if (next.kind === 'signedIn' || next.kind === 'error') {
          activeAttempt.current = undefined;
          setAttempt(undefined);
          if (next.kind === 'signedIn') onSignedIn.current();
          if (next.kind === 'error') setError(next.message);
        } else {
          timer = window.setTimeout(() => void poll(id), 400);
        }
      } catch (failure) {
        if (stopped) return;
        void steamAuthApi.cancel(id).catch(() => {});
        activeAttempt.current = undefined;
        setAttempt(undefined);
        setError(errorText(failure));
      }
    }
    void poll(attempt);
    return () => {
      stopped = true;
      window.clearTimeout(timer);
    };
  }, [attempt]);

  async function start(accountName?: string, password?: string, preferCode?: boolean) {
    if (starting || attempt) return;
    setStarting(true);
    setError('');
    setProgress({ kind: 'connecting' });
    try {
      const response = steamAuthApi.begin(method, accountName, password, preferCode);
      password = undefined;
      const id = await response;
      if (!mounted.current) {
        void steamAuthApi.cancel(id).catch(() => {});
        return;
      }
      activeAttempt.current = id;
      setAttempt(id);
    } catch (failure) {
      if (mounted.current) setError(errorText(failure));
    } finally {
      if (mounted.current) setStarting(false);
    }
  }

  function logIn(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    const credentials = new FormData(event.currentTarget);
    event.currentTarget.reset();
    void start(String(credentials.get('accountName') ?? ''), String(credentials.get('password') ?? ''), credentials.has('preferCode'));
  }

  async function submitCode(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    if (!attempt) return;
    const formData = new FormData(event.currentTarget);
    const code = String(formData.get('guardCode') ?? '');
    event.currentTarget.reset();
    setError('');
    try {
      await steamAuthApi.submitCode(attempt, code);
      setProgress({ kind: 'connecting' });
    } catch (failure) {
      setError(errorText(failure));
    }
  }

  const inProgress = starting || Boolean(attempt);
  return <section className="steam-sign-in" aria-label="Sign in to Steam">
    <button className="text-button" onClick={back}><ArrowLeft size={14} />Back to accounts</button>
    <h3>Sign in to Steam</h3>
    {!inProgress && <>
      <div className="settings-tabs" role="group" aria-label="Steam sign-in method">
        <button type="button" aria-pressed={method === 'qr'} onClick={() => { setMethod('qr'); setError(''); }}>QR code</button>
        <button type="button" aria-pressed={method === 'credentials'} onClick={() => { setMethod('credentials'); setError(''); }}>Account and password</button>
      </div>
      {method === 'qr' ?
        <button className="button primary" onClick={() => void start()}><QrCode size={16} />Show Steam QR code</button>
        : <form onSubmit={logIn}>
          <label className="field">Steam account name
            <input name="accountName" autoComplete="username" spellCheck={false} maxLength={128} required />
          </label>
          <label className="field">Steam password
            <input name="password" type="password" autoComplete="off" maxLength={256} required />
          </label>
          <label className="guard-choice"><input type="checkbox" name="preferCode" />Use a Steam Guard code if prompted</label>
          <div className="modal-actions"><button className="button primary" type="submit">Sign in</button></div>
        </form>}
    </>}
    {inProgress && progress?.kind === 'qr' && <>
      <p className="modal-copy">Scan this code with Steam Guard in the Steam Mobile app and approve the sign-in.</p>
      <div className="steam-qr"><QRCodeSVG value={progress.url} title="Steam sign-in QR code" size={192} marginSize={4} /></div>
    </>}
    {inProgress && progress?.kind === 'mobileConfirmation' && <p className="modal-copy" role="status">Approve the sign-in in the Steam Mobile app.</p>}
    {inProgress && (progress?.kind === 'deviceCode' || progress?.kind === 'emailCode') && <form onSubmit={event => void submitCode(event)}>
      <label className="field">{progress.kind === 'emailCode' ? 'Steam Guard code from your email' : 'Steam Guard code from the Steam Mobile app'}
        <input name="guardCode" autoComplete="one-time-code" spellCheck={false} maxLength={10} required />
      </label>
      {progress.incorrect && <p className="settings-message error" role="alert">Steam rejected that code. Enter a new code.</p>}
      <div className="modal-actions"><button type="submit" className="button primary">Verify code</button></div>
    </form>}
    {inProgress && progress?.kind === 'connecting' && <p className="vault-status" role="status"><LoaderCircle className="spin" size={16} />Waiting for Steam…</p>}
    {error && <p className="settings-message error" role="alert">{error}</p>}
  </section>;
}
