import { useEffect, useState } from "react";
import type { Dispatch, SetStateAction } from "react";
import type { DefaultAppsMap, InstalledAppOption } from "../../features/app/types";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { isTauriRuntime } from "../lib/tauriRuntime";

interface UseAppBootstrapOptions {
  loadApplications?: boolean;
  fetchEffectiveTransferPath: () => void;
  setDataPath: Dispatch<SetStateAction<string>>;
  setInstalledApps: Dispatch<SetStateAction<InstalledAppOption[]>>;
  setAutoStart: Dispatch<SetStateAction<boolean>>;
  setDefaultApps: Dispatch<SetStateAction<DefaultAppsMap>>;
  setFileServerEnabled: Dispatch<SetStateAction<boolean>>;
  setActualPort: Dispatch<SetStateAction<string>>;
  setLocalIp: Dispatch<SetStateAction<string>>;
  setAvailableIps: Dispatch<SetStateAction<string[]>>;
  setWinClipboardDisabled: Dispatch<SetStateAction<boolean>>;
}

interface FileServerStatusPayload {
  enabled: boolean;
  port: number;
  ip: string;
}

export const useAppBootstrap = ({
  loadApplications = true,
  fetchEffectiveTransferPath,
  setDataPath,
  setInstalledApps,
  setAutoStart,
  setDefaultApps,
  setFileServerEnabled,
  setActualPort,
  setLocalIp,
  setAvailableIps,
  setWinClipboardDisabled: _setWinClipboardDisabled
}: UseAppBootstrapOptions) => {
  // The standalone advanced window needs the list immediately. The main
  // window should open settings once before doing any registry scans.
  const [appsRequested, setAppsRequested] = useState(loadApplications);
  useEffect(() => {
    if (loadApplications) setAppsRequested(true);
  }, [loadApplications]);

  useEffect(() => {
    if (!appsRequested || !isTauriRuntime()) return;
    let disposed = false;
    invoke<{ name: string; path: string }[]>("scan_installed_apps")
      .then((apps) => {
        if (disposed) return;
        if (apps && apps.length > 0) {
          setInstalledApps(
            apps
              .map((a) => ({ label: a.name, value: a.path }))
              .sort((a, b) => a.label.localeCompare(b.label))
          );
        } else {
          console.warn("No apps found by scan_installed_apps");
        }
      })
      .catch((err) => {
        console.error("Failed to scan apps:", err);
      });

    const types = ["text", "rich_text", "image", "video", "code", "url"];
    void Promise.all(types.map(async (type) => {
      try {
        const name = await invoke<string>("get_system_default_app", { contentType: type });
        return [type, name] as const;
      } catch (err) {
        console.error(`Failed to get default for ${type}`, err);
        return null;
      }
    })).then(entries => {
      if (!disposed) setDefaultApps(prev => ({ ...prev, ...Object.fromEntries(entries.filter(entry => entry !== null)) }));
    });
    return () => { disposed = true; };
  }, [appsRequested, setDefaultApps, setInstalledApps]);

  useEffect(() => {
    if (!isTauriRuntime()) return;
    fetchEffectiveTransferPath();
    invoke<string>("get_data_path").then(setDataPath).catch(console.error);
    invoke<boolean>("is_autostart_enabled").then(setAutoStart).catch(console.error);

    let disposed = false;
    let receivedEvent = false;
    const applyStatus = (status: FileServerStatusPayload) => {
      if (disposed) return;
      setFileServerEnabled(status.enabled);
      setActualPort(status.port === 0 ? "" : status.port.toString());
      setLocalIp(status.ip);
    };
    const unlistenServer = listen<FileServerStatusPayload>("file-server-status-changed", ({ payload }) => {
      receivedEvent = true;
      applyStatus(payload);
    }).catch(error => {
      if (!disposed) console.error(error);
      return null;
    });

    invoke<FileServerStatusPayload>("get_file_server_status")
      .then((status) => {
        if (!receivedEvent) applyStatus(status);
      })
      .catch(console.error);

    invoke<string[]>("get_available_ips")
      .then((ips) => {
        if (ips && ips.length > 0) setAvailableIps(ips);
      })
      .catch(console.error);

    return () => {
      disposed = true;
      void unlistenServer.then(off => off?.()).catch(console.error);
    };
  }, [
    fetchEffectiveTransferPath,
    setActualPort,
    setAutoStart,
    setAvailableIps,
    setDataPath,
    setFileServerEnabled,
    setLocalIp,
  ]);
};
