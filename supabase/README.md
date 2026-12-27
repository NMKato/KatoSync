Created by Nikolas Kato on 27.12.2026

# Datenbank-Dateien in diesem Repo

**Diese Dateien sind Kopien.** Sie dienen Tests und Prüfungen. **Niemals von hier anwenden**, also kein `supabase db push`, kein `supabase migration up` und kein Einfügen im SQL-Editor.

- KatoSync nutzt zwei getrennte Supabase-Instanzen. Die Dateien in `migrations/` und `staged-migrations/` gehören zum Schema `katosync` der gemeinsamen KatoOS-Instanz.
- Die verbindlichen Migrationen liegen im privaten Datenbank-Repo. Dort haben sie andere Nummern als hier. Ein Push von hier würde sie als neu ansehen und ein zweites Mal ausführen.
- Änderungen an der Datenbank beginnen deshalb immer im Datenbank-Repo, mit Probelauf und ausdrücklicher Freigabe.
