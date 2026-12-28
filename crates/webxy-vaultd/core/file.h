#pragma once

#include <QString>

class Database;

namespace VaultFile
{
    // Which file is at `path`. Empty when it is not the one `db` was read from.
    QString printOf(const Database& db, const QString& path);

    // Into a new file, for this user alone. Answers why not, or nothing.
    QString store(Database& db, const QString& to);

    // In the vault's place, and `print` is the file's. The vault as it was
    // stays beside it. What another program saved since `db` was read stays
    // the vault, and `REPLACED` says so.
    extern const QString REPLACED;
    QString write(Database& db, const QString& vault, QString* print = nullptr);
} // namespace VaultFile
