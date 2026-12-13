---
run_prism: Run Prism
launch_failed: Windows could not open Prism. Open it from the Start menu.
install_failed: Windows could not finish installing Prism. Check the installation folder and permissions, then try again.
close_first: Close Prism and stop any Prism commands or web servers, then choose Retry. Check Task Manager for prism-gui.exe and prism.exe. Cancel keeps Prism installed.
check_failed: Windows could not check whether Prism is still in use. Close Prism and try uninstalling again.
undo_failed: Prism could not restore the file labels on your folders. Run prism sandbox --undo --all-workspaces in a terminal to see what went wrong, then try uninstalling again.
other_users: Another account still has Prism sandbox labels. In each account that used Prism, close Prism and run prism sandbox --undo --all-workspaces in a terminal. Then try uninstalling again.
uninstall_failed: Windows could not finish removing Prism. Close Prism for all users and try again. If files are missing, reinstall Prism in the same folder first.
keep_files: Other files remain in $INSTDIR. Prism left them in place.
remove_data: Also remove your project list, desktop preferences and local cache?$\r$\n$\r$\n$LOCALAPPDATA\prism$\r$\n$APPDATA\prism-gui$\r$\n$\r$\nChoose No to keep them for a later install. Your projects and the separate model catalogue cache stay in place.
data_failed: Prism was uninstalled, but some app data remains. Check $LOCALAPPDATA\prism and $APPDATA\prism-gui for locked files, links or project folders.
---
