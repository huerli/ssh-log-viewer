import { useEffect, useState } from 'react';
import { useViewer } from './session-context';

export type DetectedSerialPort = { path: string; description: string };

type Snapshot = {
  ports: DetectedSerialPort[];
  scanned: boolean;
  scanning: boolean;
  error: string;
};

type Subscriber = {
  notify(): void;
  fetch(): Promise<DetectedSerialPort[]>;
};

const POLL_INTERVAL_MS = 2000;
const subscribers = new Set<Subscriber>();
let snapshot: Snapshot = { ports: [], scanned: false, scanning: false, error: '' };
let signature = '';
let inFlight: Promise<void> | null = null;
let timer: number | undefined;
let visibilityBound = false;

function notifyAll() {
  for (const subscriber of subscribers) subscriber.notify();
}

function canonical(ports: DetectedSerialPort[]) {
  return ports.map(port => `${port.path}\0${port.description}`).join('\n');
}

// Enumeration is strictly read-only metadata discovery and never touches active
// serial handles; transient errors retain the previous snapshot.
function scan(explicit = false): Promise<void> {
  if (inFlight) return inFlight;
  const active = subscribers.values().next().value;
  if (!active) return Promise.resolve();
  const showBusy = explicit || !snapshot.scanned;
  if (showBusy && !snapshot.scanning) {
    snapshot = { ...snapshot, scanning: true };
    notifyAll();
  }
  inFlight = active.fetch()
    .then(result => {
      const next = Array.isArray(result) ? result : [];
      const nextSig = canonical(next);
      const changed = !snapshot.scanned || nextSig !== signature || snapshot.error !== '' || snapshot.scanning;
      if (changed) {
        signature = nextSig;
        snapshot = { ports: next, scanned: true, scanning: false, error: '' };
        notifyAll();
      }
    })
    .catch(cause => {
      const message = cause instanceof Error ? cause.message : String(cause);
      // Keep the last known list on failure so UI state never flickers or clears.
      if (snapshot.error !== message || snapshot.scanning) {
        snapshot = { ...snapshot, scanning: false, error: message };
        notifyAll();
      }
    })
    .finally(() => {
      inFlight = null;
    });
  return inFlight;
}

function startTimer() {
  if (timer !== undefined || document.hidden || !subscribers.size) return;
  timer = window.setInterval(() => {
    if (!document.hidden && subscribers.size) void scan(false);
  }, POLL_INTERVAL_MS);
}

function stopTimer() {
  if (timer === undefined) return;
  window.clearInterval(timer);
  timer = undefined;
}

function onVisibilityChange() {
  if (document.hidden) stopTimer();
  else if (subscribers.size) {
    void scan(false);
    startTimer();
  }
}

const refresh = () => scan(true);

export function useSerialPorts(enabled: boolean) {
  const api = useViewer();
  const [, setVersion] = useState(0);

  useEffect(() => {
    if (!enabled) return;
    const subscriber: Subscriber = {
      notify: () => setVersion(value => value + 1),
      fetch: () => api.serialPorts(),
    };
    const wasEmpty = subscribers.size === 0;
    subscribers.add(subscriber);
    if (!visibilityBound) {
      document.addEventListener('visibilitychange', onVisibilityChange);
      visibilityBound = true;
    }
    if (wasEmpty || !snapshot.scanned) void scan(!snapshot.scanned);
    startTimer();
    return () => {
      subscribers.delete(subscriber);
      if (!subscribers.size) {
        stopTimer();
        if (visibilityBound) {
          document.removeEventListener('visibilitychange', onVisibilityChange);
          visibilityBound = false;
        }
      }
    };
  }, [enabled, api]);

  return {
    ports: snapshot.ports,
    scanned: snapshot.scanned,
    scanning: snapshot.scanning,
    error: snapshot.error,
    refresh,
  };
}
