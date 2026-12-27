#include "BrowserMessageBuilder.h"
#include "BrowserPasskeys.h"
#include "BrowserPasskeysClient.h"
#include "PasskeyUtils.h"
#include "core/Bootstrap.h"
#include "core/Database.h"
#include "core/Entry.h"
#include "core/EntryAttributes.h"
#include "core/Group.h"
#include "core/Metadata.h"
#include "crypto/Crypto.h"
#include "keys/CompositeKey.h"
#include "keys/PasswordKey.h"

#include <QCoreApplication>
#include <QDesktopServices>
#include <QFileInfo>
#include <QJsonArray>
#include <QJsonDocument>

#include <iostream>
#include <string>

// The one call KeePassXC's core makes into QtGui.
bool QDesktopServices::openUrl(const QUrl&)
{
    return false;
}

namespace
{
    using Attr = EntryAttributes;

    QJsonObject error(const QString& why)
    {
        return {{"error", why}};
    }

    QJsonObject refused(int code)
    {
        return {{"refused", code}};
    }

    class Core
    {
    public:
        explicit Core(QString vault)
            : m_vault(std::move(vault))
        {
        }

        QJsonObject answer(const QJsonObject& asked)
        {
            const auto op = asked["op"].toString();
            if (op == "unlock") {
                return unlock(asked["password"].toString());
            }
            if (op == "forget") {
                m_key.reset();
                m_pending = {};
                return {{"ok", true}};
            }
            if (op == "drop") {
                m_pending = {};
                return {{"ok", true}};
            }
            if (op == "find") {
                return find(asked);
            }
            if (op == "finish") {
                const auto done = finish(asked["credential"].toString());
                m_pending = {};
                return done;
            }
            return error("unknown request");
        }

    private:
        struct Pending
        {
            QSharedPointer<Database> db;
            bool create = false;
            QString origin;
            QJsonObject options;
        };

        QSharedPointer<Database> open(const QSharedPointer<CompositeKey>& key, QString* why) const
        {
            auto db = QSharedPointer<Database>::create();
            return db->open(m_vault, key, why) ? db : nullptr;
        }

        QJsonObject unlock(const QString& password)
        {
            auto key = QSharedPointer<CompositeKey>::create();
            key->addKey(QSharedPointer<PasswordKey>::create(password));
            if (!QFileInfo::exists(m_vault)) {
                return error("there is no vault at " + m_vault);
            }
            QString why;
            if (!open(key, &why)) {
                return {{"wrong", why}};
            }
            m_key = key;
            return {{"ok", true}};
        }

        static bool usable(const Entry* entry, const QString& rpId)
        {
            return entry->hasPasskey() && !entry->isRecycled()
                   && entry->attributes()->value(Attr::KPEX_PASSKEY_RELYING_PARTY) == rpId;
        }

        static bool names(const QJsonArray& list, const QString& id)
        {
            for (const auto& one : list) {
                if (one.toObject()["id"].toString() == id) {
                    return true;
                }
            }
            return false;
        }

        QJsonObject find(const QJsonObject& asked)
        {
            m_pending = {};
            if (!m_key) {
                return error("the vault is locked");
            }
            Pending next;
            next.create = asked["kind"].toString() == "create";
            next.origin = asked["origin"].toString();
            if (!passkeyUtils()->isOriginAllowedWithLocalhost(true, next.origin)
                || next.origin.startsWith("file:")) {
                return refused(ERROR_PASSKEYS_ORIGIN_NOT_ALLOWED);
            }
            const auto publicKey = asked["publicKey"].toObject();
            const auto code =
                next.create ? browserPasskeysClient()->getCredentialCreationOptions(publicKey, next.origin, &next.options)
                            : browserPasskeysClient()->getAssertionOptions(publicKey, next.origin, &next.options);
            if (code) {
                return refused(code);
            }

            QString why;
            next.db = open(m_key, &why);
            if (!next.db) {
                return error(why);
            }

            const auto rpId = next.create ? next.options["rp"].toObject()["id"].toString() : next.options["rpId"].toString();
            const auto user = next.options["user"].toObject();
            const auto allowed = next.options["allowCredentials"].toArray();
            const auto excluded = next.options["excludeCredentials"].toArray();
            QJsonArray accounts;
            for (const auto* entry : next.db->rootGroup()->entriesRecursive()) {
                if (!usable(entry, rpId)) {
                    continue;
                }
                const auto id = passkeyUtils()->getCredentialIdFromEntry(entry);
                if (next.create && names(excluded, id)) {
                    return refused(ERROR_PASSKEYS_CREDENTIAL_IS_EXCLUDED);
                }
                const bool wanted = next.create
                                        ? entry->attributes()->value(Attr::KPEX_PASSKEY_USER_HANDLE) == user["id"].toString()
                                        : allowed.isEmpty() || names(allowed, id);
                if (wanted) {
                    accounts.append(QJsonObject{{"id", id}, {"name", passkeyUtils()->getUsernameFromEntry(entry)}});
                }
            }
            m_pending = next;
            QJsonObject found{{"site", rpId}, {"accounts", accounts}};
            if (next.create) {
                found["name"] = user["name"].toString();
            }
            return found;
        }

        Entry* pick(const QString& credential) const
        {
            for (auto* entry : m_pending.db->rootGroup()->entriesRecursive()) {
                if (entry->hasPasskey() && passkeyUtils()->getCredentialIdFromEntry(entry) == credential) {
                    return entry;
                }
            }
            return nullptr;
        }

        QJsonObject finish(const QString& credential)
        {
            if (!m_pending.db) {
                return error("nothing was asked");
            }
            if (m_pending.create) {
                return make(credential);
            }
            const auto* entry = pick(credential);
            if (!entry || !usable(entry, m_pending.options["rpId"].toString())) {
                return refused(ERROR_KEEPASS_NO_LOGINS_FOUND);
            }
            const auto* fields = entry->attributes();
            const auto flag = [&](const QString& name) {
                return !fields->hasKey(name) || fields->value(name) == "1" || fields->value(name) == "true";
            };
            const auto response =
                BrowserPasskeys::instance()->buildGetPublicKeyCredential(m_pending.options,
                                                                         credential,
                                                                         fields->value(Attr::KPEX_PASSKEY_USER_HANDLE),
                                                                         fields->value(Attr::KPEX_PASSKEY_PRIVATE_KEY_PEM),
                                                                         flag(Attr::KPEX_PASSKEY_FLAG_BE),
                                                                         flag(Attr::KPEX_PASSKEY_FLAG_BS));
            return response.isEmpty() ? error("the passkey did not sign") : QJsonObject{{"response", response}};
        }

        QJsonObject make(const QString& replaced)
        {
            const auto made = BrowserPasskeys::instance()->buildRegisterPublicKeyCredential(m_pending.options);
            if (made.key.isEmpty() || made.response.isEmpty()) {
                return error("the passkey was not made");
            }
            // Another program may have saved the vault since it was asked for.
            QString why;
            m_pending.db = open(m_key, &why);
            if (!m_pending.db) {
                return error("the vault was not opened again: " + why);
            }
            const auto user = m_pending.options["user"].toObject();
            const auto rpId = m_pending.options["rp"].toObject()["id"].toString();
            auto* entry = replaced.isEmpty() ? nullptr : pick(replaced);
            if (!entry) {
                entry = new Entry();
                entry->setUuid(QUuid::createUuid());
                entry->setGroup(m_pending.db->rootGroup());
                entry->setTitle(rpId + " (Passkey)");
                entry->setUsername(user["name"].toString());
                entry->setUrl(m_pending.origin);
            }
            entry->beginUpdate();
            auto* fields = entry->attributes();
            fields->set(Attr::KPEX_PASSKEY_USERNAME, user["name"].toString());
            fields->set(Attr::KPEX_PASSKEY_CREDENTIAL_ID, made.credentialId, true);
            fields->set(Attr::KPEX_PASSKEY_PRIVATE_KEY_PEM, made.key, true);
            fields->set(Attr::KPEX_PASSKEY_RELYING_PARTY, rpId);
            fields->set(Attr::KPEX_PASSKEY_USER_HANDLE, user["id"].toString(), true);
            fields->set(Attr::KPEX_PASSKEY_FLAG_BE, "1");
            fields->set(Attr::KPEX_PASSKEY_FLAG_BS, "1");
            entry->endUpdate();

            const QFileInfo file(m_vault);
            if (!m_pending.db->save(Database::Atomic, file.path() + "/" + file.completeBaseName() + ".old.kdbx", &why)) {
                return error("the vault was not saved: " + why);
            }
            return {{"response", made.response}};
        }

        QString m_vault;
        QSharedPointer<CompositeKey> m_key;
        Pending m_pending;
    };
} // namespace

int main(int argc, char** argv)
{
    if (argc != 2) {
        std::cerr << "webxy-vault-core is started by webxy-vaultd: webxy-vault-core VAULT\n";
        return 2;
    }
    if (!Crypto::init()) {
        std::cerr << "webxy-vault-core: " << Crypto::errorString().toStdString() << "\n";
        return 1;
    }
    QCoreApplication app(argc, argv);
    // No core dumps, and no other program of this user may read this memory.
    Bootstrap::bootstrap();

    Core core(QString::fromLocal8Bit(argv[1]));
    std::string line;
    while (std::getline(std::cin, line)) {
        const auto asked = QJsonDocument::fromJson(QByteArray::fromStdString(line)).object();
        const auto said = QJsonDocument(core.answer(asked)).toJson(QJsonDocument::Compact);
        std::cout << said.constData() << std::endl;
    }
    return 0;
}
