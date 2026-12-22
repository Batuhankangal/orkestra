// Picks the input control for a setting purely from its schema record.

export type SettingType = "bool" | "int" | "string" | "enum";

export interface SettingOption {
  value: string;
  label: string;
}

export interface SettingSchema {
  key: string;
  title: string;
  description: string;
  type: SettingType;
  allowed?: SettingOption[];
  min?: number;
  max?: number;
  default: unknown;
  value: unknown;
  scope: "global" | "project" | "session";
}

export type FieldKind = "switch" | "select" | "number" | "text";

export function fieldKind(schema: Pick<SettingSchema, "type" | "allowed">): FieldKind {
  switch (schema.type) {
    case "bool":
      return "switch";
    case "enum":
      return "select";
    case "int":
      return "number";
    default:
      return schema.allowed && schema.allowed.length > 0 ? "select" : "text";
  }
}

/** Converts raw input text to the setting's value type; null means invalid. */
export function parseFieldValue(schema: Pick<SettingSchema, "type" | "min" | "max">, raw: string): unknown | null {
  if (schema.type === "int") {
    if (!/^-?\d+$/.test(raw.trim())) return null;
    const n = Number(raw.trim());
    if (schema.min !== undefined && n < schema.min) return null;
    if (schema.max !== undefined && n > schema.max) return null;
    return n;
  }
  if (schema.type === "bool") return raw === "true";
  return raw;
}
