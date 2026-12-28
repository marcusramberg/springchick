#pragma once

#include <QJsonObject>
#include <QSharedPointer>
#include <QString>

class CompositeKey;
class Database;

namespace Shared
{
    // Each device's PIN is in its own copy, under a name that begins so.
    extern const QString PIN;

    // The vault without its PINs, at `to`, to be sent.
    QJsonObject copy(const QString& vault, const QSharedPointer<CompositeKey>& key, const QString& to);

    // What `from` has and the vault lacks comes into the vault. With `other`,
    // the key that opens `from`, the key that was set last is the vault's
    // after that, and `key` with it.
    QJsonObject merge(const QString& vault,
                      QSharedPointer<CompositeKey>& key,
                      const QString& from,
                      const QSharedPointer<CompositeKey>& other);

    // Empty when it is saved, and `print` is the file's. The vault as it was
    // stays beside it. What another program saved since `db` was read stays the
    // vault, and `REPLACED` says so.
    extern const QString REPLACED;
    QString write(Database& db, const QString& vault, QString* print = nullptr);
} // namespace Shared
