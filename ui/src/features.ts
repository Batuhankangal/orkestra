// Feature switches (MIMARI §14): one shared state for "is this feature on", pure helpers, and the
// rule that a feature that is off takes no space in the interface.

import { createContext, createElement, useContext, type ReactNode } from "react";
import type { Feature } from "./types";

export interface FeatureState {
  list: Feature[];
  /** False until the first feature.list answer; everything counts as off until then. */
  loaded: boolean;
}

export const NO_FEATURES: FeatureState = { list: [], loaded: false };

export const FeaturesContext = createContext<FeatureState>(NO_FEATURES);

export function FeaturesProvider({ value, children }: { value: FeatureState; children?: ReactNode }) {
  return createElement(FeaturesContext.Provider, { value }, children);
}

export function useFeatures(): FeatureState {
  return useContext(FeaturesContext);
}

export function isOn(state: FeatureState, name: string): boolean {
  return state.list.some((feature) => feature.name === name && feature.enabled);
}

/** True when at least one of the named features is on. */
export function anyOn(state: FeatureState, names: string[]): boolean {
  return names.some((name) => isOn(state, name));
}

export function useFeatureOn(name: string): boolean {
  return isOn(useFeatures(), name);
}

/** The feature whose switch is this setting key, if any. */
export function featureOfSwitch(list: Feature[], key: string): Feature | undefined {
  return list.find((feature) => feature.switch === key);
}

/** The feature a (non-switch) setting belongs to, if any. */
export function featureOfSetting(list: Feature[], key: string): Feature | undefined {
  return list.find((feature) => feature.settings.includes(key));
}

function matches(pattern: string, id: string): boolean {
  return pattern.endsWith("*") ? id.startsWith(pattern.slice(0, -1)) : pattern === id;
}

/** The feature a command id belongs to, if any (core commands belong to none). */
export function featureOfCommand(list: Feature[], id: string): Feature | undefined {
  return list.find((feature) => feature.commands.some((pattern) => matches(pattern, id)));
}

/**
 * Settings page rule: the switches live on the Features screen, and a feature's own settings are
 * hidden while it is off. Before the list is loaded nothing is hidden by feature (the page
 * shows plain settings; switches are still unknown).
 */
export function settingHidden(state: FeatureState, key: string): boolean {
  if (!state.loaded) return false;
  if (featureOfSwitch(state.list, key)) return true;
  const owner = featureOfSetting(state.list, key);
  return owner ? !owner.enabled : false;
}

/** Palette rule: a command or setting of an off feature is not offered. */
export function searchHidden(state: FeatureState, item: { kind: string; id: string }): boolean {
  if (!state.loaded) return false;
  if (item.kind === "setting") return settingHidden(state, item.id);
  const owner = featureOfCommand(state.list, item.id);
  return owner ? !owner.enabled : false;
}

/** Applies a feature.changed event or a switch setting change to the list. */
export function withEnabled(list: Feature[], name: string, enabled: boolean): Feature[] {
  return list.map((feature) => (feature.name === name ? { ...feature, enabled } : feature));
}

export function withSwitchValue(list: Feature[], key: string, value: unknown): Feature[] {
  const feature = featureOfSwitch(list, key);
  return feature && typeof value === "boolean" ? withEnabled(list, feature.name, value) : list;
}

/** Panels of the decision page: which tabs show for the current switches. */
export function decisionTabs(state: FeatureState): ("rooms" | "debates" | "reviews")[] {
  const tabs: ("rooms" | "debates" | "reviews")[] = [];
  if (isOn(state, "debate")) tabs.push("rooms", "debates");
  if (isOn(state, "review")) tabs.push("reviews");
  return tabs;
}

/** The decision page has no tab at all when both debate and review are off: no menu entry. */
export function decisionVisible(state: FeatureState): boolean {
  return decisionTabs(state).length > 0;
}

/** Features whose settings show under their own row while the feature is on (no "Settings" button). */
export const INLINE_SETTINGS = ["hands", "browser", "web"];

/** True when this feature's settings show right under its row: inline features, only while on. */
export function settingsInline(feature: Pick<Feature, "name" | "enabled">): boolean {
  return INLINE_SETTINGS.includes(feature.name) && feature.enabled;
}
