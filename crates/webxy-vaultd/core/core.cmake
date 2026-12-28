set(KX ${CMAKE_SOURCE_DIR}/src)

file(GLOB core_SOURCES
  ${KX}/core/*.cpp
  ${KX}/crypto/*.cpp ${KX}/crypto/kdf/*.cpp
  ${KX}/format/*.cpp
  ${KX}/keys/*.cpp
  ${KX}/streams/*.cpp)

add_executable(webxy-vault-core
  ${VAULT_CORE}/main.cpp
  ${VAULT_CORE}/file.cpp
  ${VAULT_CORE}/merge.cpp
  ${core_SOURCES}
  ${KX}/keys/drivers/YubiKey.h
  ${VAULT_CORE}/no_hardware_key.cpp
  ${KX}/gui/UrlTools.cpp
  ${KX}/browser/BrowserCbor.cpp
  ${KX}/browser/BrowserMessageBuilder.cpp
  ${KX}/browser/BrowserPasskeys.cpp
  ${KX}/browser/BrowserPasskeysClient.cpp
  ${KX}/browser/PasskeyUtils.cpp)

target_include_directories(webxy-vault-core PRIVATE ${KX} ${CMAKE_BINARY_DIR}/src ${KX}/browser)

# KeePassXC's headers name widgets. Their headers are given and their library
# is not, so a call into a window does not link.
target_include_directories(webxy-vault-core SYSTEM PRIVATE
  ${Qt6Widgets_INCLUDE_DIRS} ${Qt6Gui_INCLUDE_DIRS})

target_link_libraries(webxy-vault-core
  Qt6::Core Qt6::Concurrent Qt6::Network
  ${BOTAN_LIBRARIES} ${ZXCVBN_LIBRARIES} ${ZLIB_LIBRARIES} ${MINIZIP_LIBRARIES})
