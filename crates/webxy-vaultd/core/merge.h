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

    // Which file it is, without opening it. Empty when there is none.
    QString print(const QString& vault);

    // The vault without its PINs, at `to`, to be sent.
    QJsonObject copy(const QString& vault, const QSharedPointer<CompositeKey>& key, const QString& to);

    // What `from` has and the vault lacks comes into the vault. With `other`,
    // the key that opens `from`, the key that was set last is the vault's
    // after that, and `key` with it.
    QJsonObject merge(const QString& vault,
                      QSharedPointer<CompositeKey>& key,
                      const QString& from,
                      const QSharedPointer<CompositeKey>& other);

    // Empty when it is saved. The vault as it was stays beside it.
    QString write(Database& db, const QString& vault);
} // namespace Shared
