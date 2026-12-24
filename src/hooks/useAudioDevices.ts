import { useCallback, useEffect, useRef, useState } from "react";
import { listen } from "@tauri-apps/api/event";

export type Device = {
  id: string;
  name: string;
  default: boolean;
  available?: boolean;
};

export type DeviceSnapshot = {
  revision: number;
  inputs: Device[];
  outputs: Device[];
  stale: boolean;
};

type DispatchFn = <T = unknown>(action: string, args?: object) => Promise<T>;

const emptySnapshot: DeviceSnapshot = {
  revision: 0,
  inputs: [],
  outputs: [],
  stale: false,
};

function isDeviceSnapshot(value: unknown): value is DeviceSnapshot {
  if (!value || typeof value !== "object") return false;
  const candidate = value as Partial<DeviceSnapshot>;
  return (
    typeof candidate.revision === "number" &&
    Array.isArray(candidate.inputs) &&
    Array.isArray(candidate.outputs)
  );
}

function fromLegacyDevices(legacy: unknown): DeviceSnapshot {
  const pair = Array.isArray(legacy) ? legacy : [];
  return {
    revision: 0,
    inputs: Array.isArray(pair[0]) ? (pair[0] as Device[]) : [],
    outputs: Array.isArray(pair[1]) ? (pair[1] as Device[]) : [],
    stale: false,
  };
}

export function useAudioDevices(
  call: DispatchFn,
  onError?: (error: unknown) => void,
) {
  const [snapshot, setSnapshot] = useState<DeviceSnapshot>(emptySnapshot);
  const callRef = useRef(call);
  callRef.current = call;
  const onErrorRef = useRef(onError);
  onErrorRef.current = onError;

  const mountedRef = useRef(false);
  const hasRevisionRef = useRef(false);
  const revisionRef = useRef(0);
  const supportsSnapshotRef = useRef<boolean | null>(null);

  const applySnapshot = useCallback((value: unknown): boolean => {
    if (!mountedRef.current || !isDeviceSnapshot(value)) return false;
    supportsSnapshotRef.current = true;
    const next: DeviceSnapshot = {
      revision: value.revision,
      inputs: value.inputs,
      outputs: value.outputs,
      stale: Boolean(value.stale),
    };
    if (
      hasRevisionRef.current &&
      (next.revision < revisionRef.current ||
        (revisionRef.current > 0 && next.revision === revisionRef.current))
    ) {
      return false;
    }
    hasRevisionRef.current = true;
    revisionRef.current = next.revision;
    setSnapshot(next);
    return true;
  }, []);

  const loadSnapshot = useCallback(
    async (
      reconcile: boolean,
      isCancelled: () => boolean = () => !mountedRef.current,
    ) => {
      if (reconcile && supportsSnapshotRef.current === false) {
        const legacy = await callRef.current<Device[][]>("devices");
        if (!isCancelled() && !hasRevisionRef.current) {
          setSnapshot(fromLegacyDevices(legacy));
        }
        return;
      }

      const initial = await callRef.current<DeviceSnapshot | null>(
        "device_snapshot",
        reconcile ? { reconcile: true } : undefined,
      );
      if (isCancelled()) return;
      if (isDeviceSnapshot(initial)) {
        applySnapshot(initial);
        return;
      }
      if (supportsSnapshotRef.current === true) return;
      supportsSnapshotRef.current = false;
      const legacy = await callRef.current<Device[][]>("devices");
      if (!isCancelled() && !hasRevisionRef.current) {
        setSnapshot(fromLegacyDevices(legacy));
      }
    },
    [applySnapshot],
  );

  useEffect(() => {
    mountedRef.current = true;
    let disposed = false;
    let unlisten: (() => void) | undefined;

    const listenerPromise = listen<DeviceSnapshot>(
      "devices-changed",
      (event) => {
        if (disposed) return;
        applySnapshot(event.payload);
      },
    ).then((disposeFn) => {
      if (disposed) {
        disposeFn();
      } else {
        unlisten = disposeFn;
      }
    });

    void (async () => {
      try {
        await listenerPromise;
      } catch {
        // Proceed with initial fetch even if event subscription is unavailable.
      }
      if (disposed) return;
      try {
        await loadSnapshot(false, () => disposed);
      } catch (err) {
        if (!disposed) onErrorRef.current?.(err);
      }
    })();

    return () => {
      disposed = true;
      mountedRef.current = false;
      unlisten?.();
    };
  }, [applySnapshot, loadSnapshot]);

  const refresh = useCallback(() => loadSnapshot(true), [loadSnapshot]);

  return {
    snapshot,
    devices: [snapshot.inputs, snapshot.outputs] as [Device[], Device[]],
    stale: snapshot.stale,
    refresh,
  };
}
