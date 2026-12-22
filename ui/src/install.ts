// Kurulum, güncelleme ve ilk açılış (MIMARI §16.3): arayüzün saf kuralları.
import type { ProgramInfo } from "./types";

export interface UpdateStatus {
  current: string;
  available: { version: string; notes: string } | null;
  agents_running: number;
  installed: boolean;
  installing: boolean;
  error: { code: string; message: string } | null;
  last_result: { version: string; installer_started: boolean; error: string | null } | null;
}

export interface Component {
  name: string;
  file: string;
  version: string | null;
  ok: boolean;
  problem: "missing" | "no_answer" | "mismatch" | null;
}

export interface InstallInfo {
  version: string;
  install?: { installed: boolean; dir: string | null; agents_dir: string; ui_dir: string };
  components?: Component[];
  components_pending?: boolean;
  version_errors?: { file: string; version: string | null; expected: string; problem: string }[];
}

/** Bildirim: yeni sürüm var ve kullanıcı bu sürüm için "Sonra" demedi. */
export function showUpdate(status: UpdateStatus | null, postponed: string): boolean {
  return !!status?.available && status.available.version !== postponed;
}

/** Kurulum komutu olan ajan programları (ilk açılış kartının listesi). */
export function installable(programs: ProgramInfo[]): ProgramInfo[] {
  return programs.filter((program) => !!program.install_command);
}

/** Kart yalnız liste geldiyse ve kurulum komutu olan hiçbir ajan programı kurulu değilse görünür. */
export function needsFirstRun(programs: ProgramInfo[]): boolean {
  const list = installable(programs);
  return list.length > 0 && list.every((program) => !program.installed);
}

/** Kurulum komutu görünen bir terminalde koşar; bitince terminal açık kalır. */
export function installTerminalParams(program: ProgramInfo): Record<string, unknown> {
  return { shell: "powershell", args: ["-NoExit", "-Command", program.install_command], title: program.title || program.name };
}
