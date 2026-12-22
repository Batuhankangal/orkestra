import { createContext, useContext } from "react";
import tr from "./texts/tr.json";
import en from "./texts/en.json";

export type Lang = "tr" | "en";
export type TextKey = keyof typeof tr;
export type Translate = (key: TextKey, vars?: Record<string, string | number>) => string;

const tables: Record<Lang, Record<string, string>> = { tr, en };

export function normalizeLang(value: unknown): Lang {
  return value === "en" ? "en" : "tr";
}

export function translator(lang: Lang): Translate {
  const table = tables[lang];
  return (key, vars) => {
    let text = table[key] ?? tables.tr[key] ?? key;
    if (vars) for (const [name, value] of Object.entries(vars)) text = text.split(`{${name}}`).join(String(value));
    return text;
  };
}

export const TextContext = createContext<Translate>(translator("tr"));

export function useT(): Translate {
  return useContext(TextContext);
}
