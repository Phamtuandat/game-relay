// The exact displayed revision doubles as its version, so edits always require consent.
const key = 'game-relay.acceptedDisclaimer';

export function hasAccepted(version: string): boolean {
  try {
    return window.localStorage.getItem(key) === version;
  } catch {
    return false;
  }
}

export function acceptDisclaimer(version: string): boolean {
  try {
    window.localStorage.setItem(key, version);
    return hasAccepted(version);
  } catch {
    return false;
  }
}
