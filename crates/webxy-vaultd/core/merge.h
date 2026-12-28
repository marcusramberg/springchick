#pragma once

#include <QJsonObject>
#include <QSharedPointer>
#include <QString>

class CompositeKey;

namespace Shared
{
    // Each device's PIN is in its own copy, under a name that begins so.
    extern const QString PIN;

    // The vault without its PINs, at `to`, to be sent.
    QJsonObject copy(const QString& vault, const QSharedPointer<CompositeKey>& key, const QString& to);

    // Whose key it is that opens another copy.
    enum class Key
    {
        Vaults,
        Typed,
        // The vault had it before the one it has now.
        Former,
        FormerTyped,
    };

    // What `from` has and the vault lacks comes into the vault. Of two keys the
    // one that was set last is the vault's after that, and `key` with it. A
    // former one never is, and has to be typed where it says it is the later.
    QJsonObject merge(const QString& vault,
                      QSharedPointer<CompositeKey>& key,
                      const QString& from,
                      const QSharedPointer<CompositeKey>& other,
                      Key which);
} // namespace Shared
