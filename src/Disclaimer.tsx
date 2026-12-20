import { type ReactNode, useState } from 'react';
import { ArrowUpRight, FileText } from 'lucide-react';
import markdown from '../DISCLAIMER.md?raw';
import { acceptDisclaimer, hasAccepted } from './acceptance';
import { Modal } from './Modal';
import { errorText, libraryApi } from './model';

const version = markdown.trim().replace(/\r\n/g, '\n');
const [heading, ...paragraphs] = version.split('\n\n');
const title = heading.replace(/^# /, '');

function DisclaimerDialog({ close, children }: { close?: () => void; children: ReactNode }) {
  return <Modal label={title} className="legal-modal" dismiss={close}>
    <div className="modal-icon"><FileText size={22} /></div>
    <h2>{title}</h2>
    {paragraphs.map(text => <p key={text}>{text}</p>)}
    {children}
  </Modal>;
}

export function DisclaimerGate({ children }: { children: ReactNode }) {
  const [accepted, setAccepted] = useState(() => hasAccepted(version));
  const [failed, setFailed] = useState(false);
  if (accepted) return children;
  function accept() {
    if (acceptDisclaimer(version)) setAccepted(true);
    else setFailed(true);
  }

  return <DisclaimerDialog>
    {failed && <p role="alert">Could not save acceptance. Enable local storage and try again.</p>}
    <div className="modal-actions">
      <button className="button primary" onClick={accept}>I accept the disclaimer</button>
    </div>
  </DisclaimerDialog>;
}

export function About() {
  const [open, setOpen] = useState(false);
  const [supportError, setSupportError] = useState<string>();
  const close = () => setOpen(false);

  async function openSupport() {
    setSupportError(undefined);
    try {
      await libraryApi.openPage('support');
    } catch (error) {
      setSupportError(errorText(error));
    }
  }

  return <details className="settings-about">
    <summary>About</summary>
    <button className="text-button" onClick={() => setOpen(true)}>{title}</button>
    <button className="text-button" onClick={() => void openSupport()}>Support development <ArrowUpRight size={14} /></button>
    {supportError && <p className="settings-message error" role="alert">{supportError}</p>}
    {open && <DisclaimerDialog close={close}>
      <div className="modal-actions">
        <button className="button secondary" onClick={close}>Close</button>
      </div>
    </DisclaimerDialog>}
  </details>;
}
