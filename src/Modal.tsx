import { type ReactNode, useEffect, useRef } from 'react';

export function Modal({ children, className = '', label, dismiss }: {
  children: ReactNode; className?: string; label: string; dismiss?: () => void;
}) {
  const ref = useRef<HTMLDialogElement>(null);
  useEffect(() => {
    const dialog = ref.current;
    dialog?.showModal();
    return () => dialog?.close();
  }, []);
  return <dialog ref={ref} className={`modal ${className}`} aria-label={label} onCancel={event => {
    event.preventDefault();
    dismiss?.();
  }}>{children}</dialog>;
}
