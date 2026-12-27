// Created by Nikolas Kato on 27.12.2026
// Rust-Quelltext ohne Zeilenlayout: Prüfungen vergleichen den Inhalt, nicht die Formatierung.
export const ohneLayout = (source: string) =>
  source.replace(/\s+/g, " ").replace(/([([{]) /g, "$1").replace(/,? ([)\]}])/g, "$1");
