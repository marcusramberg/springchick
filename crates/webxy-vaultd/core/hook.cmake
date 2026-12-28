# Loaded through CMAKE_PROJECT_KeePassXC_INCLUDE, so KeePassXC's own tree is
# built as released, with no patch. A deferred call reads its variables late.
set(VAULT_CORE ${CMAKE_CURRENT_LIST_DIR})
cmake_language(DEFER DIRECTORY ${CMAKE_SOURCE_DIR}
  CALL include ${VAULT_CORE}/core.cmake)
