#include "merge.h"

#include "BrowserMessageBuilder.h"
#include "BrowserPasskeys.h"
#include "BrowserPasskeysClient.h"
#include "PasskeyUtils.h"
#include "core/Bootstrap.h"
#include "core/CustomData.h"
#include "core/Database.h"
#include "core/Entry.h"
#include "core/EntryAttributes.h"
#include "core/Group.h"
#include "core/Metadata.h"
#include "core/UrlTools.h"
#include "crypto/Crypto.h"
#include "crypto/Random.h"
#include "crypto/kdf/Argon2Kdf.h"
#include "keys/CompositeKey.h"
#include "keys/PasswordKey.h"

#include <QCoreApplication>
#include <QCryptographicHash>
#include <QDesktopServices>
#include <QFile>
#include <QFileInfo>
#include <QJsonArray>
#include <QJsonDocument>

#include <iostream>
#include <string>

#include <sys/stat.h>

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
            if (op == "pin") {
                return pin(asked["pin"].toString());
            }
            if (op == "set_pin") {
                return setPin(asked["pin"].toString());
            }
            if (op == "forget") {
                m_key.reset();
                m_before.reset();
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
            if (op == "logins") {
                return logins(asked["origin"].toString());
            }
            if (op == "login") {
                const auto told = login(asked["origin"].toString(), asked["id"].toString());
                m_pending = {};
                return told;
            }
            if (op == "compare") {
                return compare(asked);
            }
            if (op == "save") {
                return save(asked);
            }
            if (op == "copy") {
                return m_key ? shutBy(Shared::copy(m_vault, m_key, asked["to"].toString())) : error("the vault is locked");
            }
            if (op == "merge") {
                return merge(asked["from"].toString(), asked["password"].toString());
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

        static QSharedPointer<CompositeKey> keyOf(const QString& password)
        {
            auto key = QSharedPointer<CompositeKey>::create();
            key->addKey(QSharedPointer<PasswordKey>::create(password));
            return key;
        }

        // The password only when it is not this vault's own.
        QJsonObject merge(const QString& from, const QString& password)
        {
            m_pending = {};
            if (!m_key) {
                return error("the vault is locked");
            }
            auto did = Shared::merge(m_vault, m_key, from, password.isEmpty() ? nullptr : keyOf(password));
            if (did.contains("other_key") && password.isEmpty() && m_before) {
                did = Shared::merge(m_vault, m_key, from, m_before);
            }
            return shutBy(did);
        }

        // The server still has the vault with the password it had until now.
        QJsonObject shutBy(const QJsonObject& did)
        {
            if (did.contains("shut")) {
                m_before = std::exchange(m_key, nullptr);
            }
            return did;
        }

        QJsonObject unlock(const QString& password)
        {
            const auto key = keyOf(password);
            if (!QFileInfo::exists(m_vault)) {
                return error("there is no vault at " + m_vault);
            }
            QString why;
            const auto db = open(key, &why);
            if (!db) {
                return {{"wrong", why}};
            }
            if (m_key && m_key->rawKey() != key->rawKey()) {
                m_before = m_key;
            }
            m_key = key;
            return {{"ok", true}, {"pin", !pinOf(*db).isEmpty()}};
        }

        static QString pinName()
        {
            // Not QSysInfo::machineUniqueId(): nixpkgs' Qt says that there is none.
            QFile file("/etc/machine-id");
            const auto device = file.open(QIODevice::ReadOnly) ? file.readAll().trimmed() : QByteArray();
            if (device.isEmpty()) {
                return {};
            }
            const auto hash = QCryptographicHash::hash("webxy-vault pin " + device, QCryptographicHash::Sha256);
            return Shared::PIN + hash.toHex().left(32);
        }

        static QString pinOf(Database& db)
        {
            const auto name = pinName();
            return name.isEmpty() ? QString() : db.metadata()->customData()->value(name);
        }

        static QByteArray hashed(const QString& pin, const QByteArray& seed)
        {
            Argon2Kdf kdf(Argon2Kdf::Type::Argon2id);
            QByteArray hash;
            const bool done = kdf.setSeed(seed) && kdf.setRounds(ARGON2_DEFAULT_ROUNDS) && kdf.transform(pin.toUtf8(), hash);
            return done ? hash : QByteArray();
        }

        QJsonObject pin(const QString& typed) const
        {
            if (!m_key) {
                return error("the vault is locked");
            }
            QString why;
            const auto db = open(m_key, &why);
            if (!db) {
                return error(why);
            }
            const auto kept = pinOf(*db).split(' ');
            if (kept.size() != 2) {
                return {{"pin", "none"}};
            }
            const auto hash = hashed(typed, QByteArray::fromHex(kept[0].toLatin1()));
            const bool right = !hash.isEmpty() && hash == QByteArray::fromHex(kept[1].toLatin1());
            return {{"pin", right ? "right" : "wrong"}};
        }

        QJsonObject setPin(const QString& typed) const
        {
            if (!m_key) {
                return error("the vault is locked");
            }
            const auto name = pinName();
            if (name.isEmpty()) {
                return error("there is no /etc/machine-id to keep a PIN for this device by");
            }
            const auto seed = randomGen()->randomArray(32);
            const auto hash = hashed(typed, seed);
            if (hash.isEmpty()) {
                return error("the PIN could not be hashed");
            }
            QString why;
            const auto db = open(m_key, &why);
            if (!db) {
                return error(why);
            }
            db->metadata()->customData()->set(name, QString::fromLatin1(seed.toHex() + ' ' + hash.toHex()));
            const auto wrong = write(*db);
            return wrong.isEmpty() ? QJsonObject{{"pin", "set"}} : error(wrong);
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
                    accounts.append(QJsonObject{{"id", id}, {"name", passkeyUtils()->getUsernameFromEntry(entry)}, {"title", entry->title()}});
                }
            }
            m_pending = next;
            QJsonObject found{{"site", rpId}, {"accounts", accounts}};
            if (next.create) {
                found["name"] = user["name"].toString();
            }
            return found;
        }

        // An address with no scheme is an https one. A login for a whole
        // public suffix (github.io) is for none of the sites under it.
        static bool covers(const QString& address, const QUrl& page)
        {
            const QUrl at(address.contains("://") ? address : "https://" + address);
            const auto port = [](const QUrl& url) { return url.port(url.scheme() == "https" ? 443 : 80); };
            const auto host = at.host();
            if (host.isEmpty() || at.scheme() != page.scheme() || port(at) != port(page)) {
                return false;
            }
            if (host == page.host()) {
                return true;
            }
            // Of the page's host: asked of "github.io" itself, KeePassXC says "io".
            const auto suffix = urlTools()->getTopLevelDomainFromUrl(page.host());
            return host.endsWith("." + suffix) && page.host().endsWith("." + host);
        }

        static QString filled(const Entry* entry, const QString& text)
        {
            return entry->resolveMultiplePlaceholders(text);
        }

        static QUrl page(const QString& origin)
        {
            const QUrl url(origin);
            const bool web = url.scheme() == "https" || url.scheme() == "http";
            return web && !url.host().isEmpty() ? url : QUrl();
        }

        // Those for the very host first.
        static QList<Entry*> loginsFor(const Database& db, const QUrl& page)
        {
            QList<Entry*> exact, above;
            if (page.isEmpty()) {
                return exact;
            }
            for (auto* entry : db.rootGroup()->entriesRecursive()) {
                // KeePassXC's own setting, "Hide this entry from the browser extension".
                const bool hidden = entry->customData()->value("BrowserHideEntry") == "true";
                if (hidden || entry->isRecycled() || entry->password().isEmpty()) {
                    continue;
                }
                bool covered = false, same = false;
                for (const auto& address : entry->getAllUrls()) {
                    if (covers(address, page)) {
                        covered = true;
                        same |= QUrl(address.contains("://") ? address : "https://" + address).host() == page.host();
                    }
                }
                if (covered) {
                    (same ? exact : above).append(entry);
                }
            }
            return exact + above;
        }

        QJsonObject logins(const QString& origin)
        {
            m_pending = {};
            if (!m_key) {
                return error("the vault is locked");
            }
            Pending next;
            next.origin = origin;
            QString why;
            next.db = open(m_key, &why);
            if (!next.db) {
                return error(why);
            }
            QJsonArray accounts;
            for (const auto* entry : loginsFor(*next.db, page(origin))) {
                accounts.append(QJsonObject{
                    {"id", entry->uuidToHex()}, {"name", filled(entry, entry->username())}, {"title", filled(entry, entry->title())}});
            }
            m_pending = next;
            return {{"site", page(origin).host()}, {"accounts", accounts}};
        }

        QJsonObject login(const QString& origin, const QString& id) const
        {
            if (!m_pending.db || m_pending.origin != origin) {
                return error("nothing was asked");
            }
            for (const auto* entry : loginsFor(*m_pending.db, page(origin))) {
                if (entry->uuidToHex() == id) {
                    return {{"login",
                             QJsonObject{{"name", filled(entry, entry->username())},
                                         {"password", filled(entry, entry->password())}}}};
                }
            }
            return error("that login is not for " + origin);
        }

        QJsonObject compare(const QJsonObject& asked) const
        {
            if (!m_key) {
                return error("the vault is locked");
            }
            QString why;
            const auto db = open(m_key, &why);
            if (!db) {
                return error(why);
            }
            const auto name = asked["name"].toString();
            QList<Entry*> named;
            for (auto* entry : loginsFor(*db, page(asked["origin"].toString()))) {
                if (!name.isEmpty() && filled(entry, entry->username()) != name) {
                    continue;
                }
                if (filled(entry, entry->password()) == asked["password"].toString()) {
                    return {{"known", "same"}};
                }
                named.append(entry);
            }
            // With no name typed, one of several cannot be told from the rest.
            if (named.isEmpty() || (name.isEmpty() && named.size() > 1)) {
                return {{"known", "new"}};
            }
            const auto* entry = named.first();
            return {{"known", "differs"}, {"id", entry->uuidToHex()}, {"name", filled(entry, entry->username())}};
        }

        QJsonObject save(const QJsonObject& asked) const
        {
            const auto site = page(asked["origin"].toString());
            const auto password = asked["password"].toString();
            if (!m_key) {
                return error("the vault is locked");
            }
            if (site.isEmpty() || password.isEmpty()) {
                return error("there is nothing to save");
            }
            QString why;
            const auto db = open(m_key, &why);
            if (!db) {
                return error(why);
            }
            const auto id = asked["id"].toString();
            Entry* entry = nullptr;
            if (id.isEmpty()) {
                entry = new Entry();
                entry->setUuid(QUuid::createUuid());
                entry->setGroup(db->rootGroup());
                entry->setTitle(site.host());
                entry->setUsername(asked["name"].toString());
                entry->setUrl(asked["origin"].toString());
            } else {
                for (auto* one : loginsFor(*db, site)) {
                    entry = one->uuidToHex() == id ? one : entry;
                }
            }
            if (!entry) {
                return error("that login is not for " + site.host());
            }
            entry->beginUpdate();
            entry->setPassword(password);
            entry->endUpdate();
            const auto wrong = write(*db);
            return wrong.isEmpty() ? QJsonObject{{"saved", true}} : error(wrong);
        }

        QString write(Database& db) const
        {
            return Shared::write(db, m_vault);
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

            const auto wrong = write(*m_pending.db);
            return wrong.isEmpty() ? QJsonObject{{"response", made.response}} : error(wrong);
        }

        QString m_vault;
        QSharedPointer<CompositeKey> m_key, m_before;
        Pending m_pending;
    };
} // namespace

int main(int argc, char** argv)
{
    if (argc != 2) {
        std::cerr << "webxy-vault-core is started by webxy-vaultd: webxy-vault-core VAULT\n";
        return 2;
    }
    umask(0077);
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
