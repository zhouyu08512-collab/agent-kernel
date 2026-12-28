export const EN_ERRORS = {
  "这个 Bot 绑定的账号已经不在了，消息没有发出，也没有换用别的账号。请到设置里给它重新选一个账号。":
    "The account this bot was tied to is gone. Nothing was sent, and no other account was used instead. Choose another account for it in Settings.",
  "密钥里有不能用的字符，请重新复制一次。": "The key contains characters that cannot be used. Copy it again.",
  "没能保存调度设置。请检查磁盘空间后再试。": "The model choice settings could not be saved. Check disk space and try again.",
  "请先填写排行榜密钥。": "Enter a leaderboard key first.",
  "排行榜网站不接受这个密钥。请检查后重新填写。": "The leaderboard site rejected this key. Check it and enter it again.",
  "今天的免费查询次数用完了，明天会自动再试。原有数据不变。": "The free requests for today are used up. Studio tries again tomorrow; the existing data stays.",
  "没能连上排行榜网站。原有数据不变，请稍后再试。": "The leaderboard site could not be reached. The existing data stays; try again later.",
  "排行榜网站没有及时回应。原有数据不变，请稍后再试。": "The leaderboard site did not answer in time. The existing data stays; try again later.",
  "排行榜网站返回的数据过大，没有使用。原有数据不变。": "The leaderboard site returned too much data, so it was not used. The existing data stays.",
  "读不懂排行榜网站返回的数据，没有使用。原有数据不变。": "The data from the leaderboard site could not be read, so it was not used. The existing data stays.",
  "排行榜网站没有返回模型。原有数据不变。": "The leaderboard site returned no models. The existing data stays.",
  "更新期间密钥变了，这次结果没有使用。请再更新一次。": "The key changed during the update, so the result was not used. Update again.",
  "这个模型没有登录，或登录已失效。Antigravity 可以在设置的账号页登录，Gemini 请在终端运行一次 gemini 完成登录，然后再试。存在系统钥匙串里的 Gemini API key 在只读沙箱里用不了，请改用 Google 账号登录。":
    "This model is not signed in, or its sign-in has expired. Sign in to Antigravity on the Accounts page in Settings, or run gemini once in Terminal to sign in to Gemini, then try again. A Gemini API key kept in the system keychain cannot be used inside the read-only sandbox, so sign in with a Google account instead.",
  "厂商程序没有接受切换到所选模型的请求，所以这条消息没有发送，也没有改用别的模型。请在设置里刷新这个账号的模型列表，重新选一个模型后再试。":
    "The vendor program did not accept the switch to the chosen model, so this message was not sent and no other model was used. Refresh this account's model list in Settings, choose a model again, and retry.",
  "只读沙箱没能启动，所以没有运行这个模型通道，也没有改成不受限制地运行。请重启 Studio 再试，或换用 Codex、Claude。":
    "The read-only sandbox could not start, so this model channel was not run, and it was not run without limits either. Restart Studio and try again, or use Codex or Claude.",
  "这个模型的启动程序是脚本包装，只读沙箱管不住它，所以没有运行。请用官方方式重新安装 Antigravity 或 Gemini 后再试。":
    "This model's launcher is a wrapper script that the read-only sandbox cannot contain, so it was not run. Reinstall Antigravity or Gemini the official way and try again.",
  "项目或配置目录的路径里有只读沙箱处理不了的字符，所以没有运行。请改名后再试。":
    "The project or settings path contains characters the read-only sandbox cannot handle, so nothing was run. Rename it and try again.",
  "只读沙箱需要的目录没有准备好，所以没有运行。请检查磁盘空间和用户目录的权限后再试。":
    "The folders the read-only sandbox needs could not be prepared, so nothing was run. Check disk space and home folder permissions, then try again.",
  "这个模型启动时要运行别的命令，被只读沙箱拦下了，会话没有打开。请检查项目和用户的 .gemini/settings.json，去掉 tools.discoveryCommand 之类的启动命令后再试。":
    "This model tried to run another command while starting. The read-only sandbox blocked it and the session did not open. Check .gemini/settings.json in the project and in your home folder, remove startup commands such as tools.discoveryCommand, and try again.",
  "模型想修改文件或运行命令，但这里只让它看和回答，所以没有执行，也没有给出文字回复。":
    "The model tried to change files or run commands. Here it may only look and answer, so nothing was done, and the model gave no written reply.",
  "Studio 代为保存文件的本机服务没能启动，所以没有运行这个模型。请重启 Studio 再试，或换用 Codex、Claude。":
    "The local service Studio uses to save files for this model could not start, so the model was not run. Restart Studio and try again, or use Codex or Claude.",
  "Claude 已经找不到这个话题之前的会话，可能是被它自己清理了。请把这条消息再发一次，会从新会话开始；Claude 看不到更早的内容，需要时请把要点写进消息里。":
    "Claude can no longer find the earlier conversation of this thread. It may have cleaned it up. Send this message again to start a new conversation. Claude cannot see anything earlier, so include the main points if they matter.",
  "模型想修改文件或运行命令，但本轮是只读的，所以没有执行，也没有给出文字回复。需要改文件时，请把权限模式换成逐次审阅或边界自动，并选择可改文件的角色，再发一次。":
    "The model tried to change files or run commands. This turn is read-only, so nothing was done, and the model gave no written reply. To let it change files, switch the permission mode to “Review each time” or “Auto within limits”, pick a role that can edit files, and send again.",
  "模型想修改文件或运行命令，但没有执行，也没有给出文字回复。原因在这条回复的工作记录里。这个通道不能运行命令，需要时请换用 Codex。":
    "The model tried to change files or run commands. Nothing was done, and the model gave no written reply. The reason is in this reply's work log. This channel cannot run commands; use Codex when you need that.",
  "无人批准，已按默认拒绝处理": "Nobody approved this, so it was refused by default",
  "本轮只读，文件没有改动。": "This turn is read-only. The file was not changed.",
  "没有获得批准，文件没有改动。": "This was not approved. The file was not changed.",
  "等待批准期间文件内容变了，这次写入已作废。": "The file changed while waiting for approval, so this write was cancelled.",
  "本轮已经停止，没有修改。": "This turn has already stopped. Nothing was changed.",
  "权限模式已经改变，这次写入已作废。": "The permission mode has changed, so this write was cancelled.",
  "文件没有保存成功，原文件没有改动。": "The file could not be saved. The original was not changed.",
  "读不到这个文件，没有修改。": "This file could not be read. Nothing was changed.",
  "路径里有符号链接，或者不是普通文件，没有修改。": "The path contains a symbolic link or is not a regular file. Nothing was changed.",
  "这个路径不在当前项目里，没有修改。": "This path is outside the current project. Nothing was changed.",
  "请使用完整的文件路径。": "A full file path is required. Nothing was changed.",
  "新内容超过 2 MB，无法给用户展示，没有修改。": "The new content is over 2 MB and cannot be shown for review. Nothing was changed.",
  "新内容不是文本，没有修改。": "The new content is not text. Nothing was changed.",
  "这不是 UTF-8 文本文件，没有修改。": "This is not a UTF-8 text file. Nothing was changed.",
  "文件超过 2 MB，无法给用户展示差异，没有修改。": "The file is over 2 MB and its changes cannot be shown for review. Nothing was changed.",
  "这个磁盘不支持安全地替换文件，没有修改。": "This disk does not support replacing files safely. Nothing was changed.",
  "缺少文件路径。": "The file path is missing. Nothing was changed.",
  "缺少文件内容。": "The file content is missing. Nothing was changed.",
  "缺少要替换的原文。": "The text to replace is missing. Nothing was changed.",
  "缺少替换后的内容。": "The replacement text is missing. Nothing was changed.",
  "文件不存在，没有修改。": "The file does not exist. Nothing was changed.",
  "要替换的原文是空的，没有修改。": "The text to replace is empty. Nothing was changed.",
  "文件里找不到要替换的原文，没有修改。请重新读取文件，逐字照抄原文。":
    "The text to replace was not found in the file. Nothing was changed.",
  "要替换的原文在文件里出现多次，没有修改。请多带几行上下文。":
    "The text to replace appears more than once in the file. Nothing was changed.",
  "文件不存在，没有改动。": "The file does not exist. Nothing was changed.",
  "目标路径已经存在，没有移动。": "The destination path already exists. Nothing was moved.",
  "缺少源文件路径 from_path。": "The source path (from_path) is missing.",
  "缺少目标文件路径 to_path。": "The destination path (to_path) is missing.",
  "源路径和目标路径相同，没有移动。": "The source and destination paths are identical. Nothing was moved.",
  "这个磁盘不支持安全地移动文件，没有移动。": "This disk does not support moving files safely. Nothing was moved.",
  "Studio 不支持工具 `{raw_tool}`。": "Studio does not support tool `{raw_tool}`.",
  "缺少要执行的命令 command。": "The command to execute (command) is missing.",
  "无法解析当前项目根目录，拒绝执行命令。": "Unable to resolve the current project root; command execution refused.",
  "无法建立项目边界，拒绝执行命令。": "Unable to establish project boundary; command execution refused.",
  "cwd 不在允许的项目边界内，拒绝执行命令。": "The working directory is outside the allowed project boundary; command execution refused.",
  "指定的 cwd 不是有效目录，拒绝执行命令。": "The specified working directory is not a valid folder; command execution refused.",
  "系统沙箱（sandbox-exec）不可用，拒绝无沙箱执行命令。": "System sandbox (sandbox-exec) is unavailable; unsandboxed command execution refused.",
  "缺少桌面目标 target。": "The desktop target (target) is missing.",
  "缺少桌面任务目标 goal。": "The desktop task goal (goal) is missing.",
  "命令工作目录不在允许的项目范围内，没有执行。": "The command working directory is outside the allowed project scope. Nothing was executed.",
  "模型用了自带的写文件工具，文件没有保存。已自动提醒它改用 Studio 的工具，只提醒一次，用量照常计入。":
    "The model used its own file tool and the file was not saved. It was reminded once, automatically, to use Studio's tool. The extra usage is counted as usual.",
  ".git 里的文件不能由模型修改。": "Models cannot change files inside .git.",
  "这个路径不在允许修改的范围里，没有修改。": "This path is outside the area that may be changed. Nothing was changed.",
  "这个文件会被 Git 当作脚本或配置执行，自动模式下不能修改。需要时请用户改用逐次审阅模式。":
    "Git runs this file as a script or reads its settings from it, so it cannot be changed in “Auto within limits”. Switch to “Review each time” if you need it.",
  "本轮改了会被 Git 当作脚本或配置执行的文件。在终端里运行 Git 之前，请先看清内容。":
    "This turn changed files that Git runs as scripts or reads its settings from. Read them carefully before you run Git in a terminal.",
  "本轮改了会被当作设置或命令执行的文件。请先看清内容，再打开对应的程序。":
    "This turn changed files that are used as settings or commands. Read them carefully before you open the program that uses them.",
  "这个文件夹的 Git 仓库和之前记录的不一样，Studio 已停止读取改动，撤回也先暂停。请到“Diff/审查”里查看并确认。":
    "This folder's Git repository is not the one Studio recorded, so Studio stopped reading changes and paused undo. Check and confirm it under Changes.",
  "本轮改了不归这个项目的 Git 管的文件（被忽略，或在嵌套的仓库里）。用本轮的检查点可以撤回；重启 Studio 后就不能再撤回了。":
    "This turn changed files that this project's Git does not track (ignored, or inside a nested repository). This turn's checkpoint can undo them until Studio restarts.",
  "本轮改了不归这个项目的 Git 管的文件（被忽略，或在嵌套的仓库里），检查点撤不回。":
    "This turn changed files that this project's Git does not track (ignored, or inside a nested repository). A checkpoint cannot undo them.",
  "本轮新建了不归这个项目的 Git 管的文件（被忽略，或在嵌套的仓库里）。撤回时不会删除它们。":
    "This turn created files that this project's Git does not track (ignored, or inside a nested repository). Undo leaves them in place.",
  "不归这个项目的 Git 管的文件太多，没有检查完。没有列出的文件也可能被改了。":
    "Too many files are not tracked by this project's Git, so not all were checked. Files not listed here may have changed too.",
  "这些是子模块。Studio 没有检查里面的文件有没有改动，检查点也撤不回。":
    "These are submodules. Studio did not check whether files inside them changed, and a checkpoint cannot undo changes there.",
  "这个文件（.husky / .githooks / .envrc / .mcp.json）会被当作钩子或命令设置执行，自动模式下不能修改。需要时请用户改用逐次审阅模式。":
    "This file (.husky / .githooks / .envrc / .mcp.json) runs as a hook or command setting and cannot be changed in “Auto within limits”. Switch to “Review each time” if you need it.",
  "这个文件在项目里的另一个 Git 仓库中，检查点撤不回，自动模式下不能修改。需要时请用户改用逐次审阅模式。":
    "This file belongs to another Git repository inside the project, so a checkpoint cannot undo changes to it, and it cannot be changed in “Auto within limits”. Switch to “Review each time” if you need it.",
  "这个文件在项目里的另一个 Git 仓库中，检查点不一定能撤回这次改动。":
    "This file belongs to another Git repository inside the project, so a checkpoint may not be able to undo this change.",
  "Git 没有正常回答，不能确认检查点能撤回这个文件，自动模式下不能修改。需要时请用户改用逐次审阅模式。":
    "Git did not answer properly, so it is unclear whether a checkpoint could undo changes to this file, and it cannot be changed in “Auto within limits”. Switch to “Review each time” if you need it.",
  "Git 没有正常回答，这次改动可能撤不回。": "Git did not answer properly, so this change may not be undoable.",
  "整个文件的换行符也会改变，下面的差异里看不出来。": "The line endings of the whole file will change too. The diff below does not show that.",
  "写入时这个文件又被修改，没能恢复原状。换下来的内容没有删除，在同一目录：{name}":
    "The file was edited during the write and could not be put back. The replaced content was not deleted; it is in the same folder as {name}",
  "这个文件会被 Git 当作脚本或配置执行，批准前请看清内容。":
    "Git runs this file as a script or reads its settings from it. Read the content carefully before you approve.",
  "这个文件会被当作设置或命令执行，批准前请看清内容。": "This file is used as settings or commands. Read the content carefully before you approve.",
  "这个文件被 Git 忽略，检查点不一定能撤回这次改动。": "Git ignores this file, so a checkpoint may not be able to undo this change.",
  "文件在你查看之后又被修改，操作没有执行，新内容保持原样。":
    "The file changed after you viewed it. Nothing was done and the new content is untouched.",
  "这条命令风险过高，已被安全守卫拒绝。": "This command is too risky, so the safety guard rejected it.",
  "这个终端属于另一个项目，操作没有执行。": "This terminal belongs to another project. Nothing was done.",
  "终端会话已不存在，请新建终端。": "This terminal session no longer exists. Open a new terminal.",
  "没有需要处理的改动。": "There are no changes to act on.",
  "该文件在已冻结的编辑边界之外，操作没有执行。": "This file is outside the frozen editing area. Nothing was done.",
  "当前是 Plan 只读模式，操作没有执行。": "Plan mode is read-only. Nothing was done.",
  "项目所在的磁盘不支持安全替换，操作没有执行。": "The disk this project is on does not support safe replacement. Nothing was done.",
  "没有找到 Chrome，无法打开隔离浏览器。": "Chrome was not found, so the isolated browser cannot open.",
  "已经有一个隔离浏览器在运行，请先关闭它。": "An isolated browser is already running. Close it first.",
  "浏览器已经关闭，请重新打开。": "The browser is closed. Open it again.",
  "这个操作权限已失效，请关闭浏览器后重新打开。": "This permission has expired. Close the browser and open it again.",
  "当前权限不允许这个操作。": "The current permission does not allow this.",
  "浏览器正由另一个话题使用，操作没有执行。": "Another thread is using the browser. Nothing was done.",
  "检测到系统密码弹窗，浏览器已关闭。处理完弹窗后可以重新打开。":
    "A system password prompt appeared, so the browser was closed. Deal with the prompt, then open the browser again.",
  "只能打开 http 或 https 网址，且网址里不能带账号密码。":
    "Only http or https addresses can be opened, and they must not contain a user name or password.",
  "这个元素不支持该操作，或没有找到对应的选项。": "This element does not support that action, or the option was not found.",
  "这里涉及密码、验证码或支付信息，请点“由我来操作”亲自填写。":
    "This involves a password, a verification code or payment details. Select “Let me take over” and fill it in yourself.",
  "网页打不开，请检查网址或网络。": "The page could not be opened. Check the address or your network.",
  "网页窗口已关闭，请关闭浏览器后重新打开。": "The page window was closed. Close the browser and open it again.",
  "浏览器正由你操作，交还后才能继续。": "You are controlling the browser. Hand it back to continue.",
  "页面已经变化，请刷新画面后再操作。": "The page has changed. Refresh the view and try again.",
  "这个元素目前不可用。": "This element is not available right now.",
  "这个元素被遮挡或不可见，没有点击。": "This element is covered or not visible, so it was not clicked.",
  "网页长时间没有响应，操作可能没有完成，请刷新画面确认。":
    "The page did not respond for a long time and the action may not have finished. Refresh the view to check.",
  "浏览器操作失败，请刷新画面确认后重试。": "The browser action failed. Refresh the view to check, then try again.",
  "当前模型通道不支持图片。请换用 Codex、Claude 或 Antigravity，或移除图片。":
    "This model does not accept images. Use Codex, Claude or Antigravity, or remove the images.",
  "当前模型通道不支持图片。请换一个模型，或移除图片。": "This model does not accept images. Choose another model or remove the images.",
  "目前只能发送图片，请移除其他文件。": "Only images can be sent for now. Remove the other files.",
  "一条消息最多带 10 个附件。": "A message can have at most 10 attachments.",
  "图片已不在本机，请重新添加。": "The image is no longer on this Mac. Add it again.",
  "超过 10MB 上限。": "Over the 10 MB limit.",
  "这个账号的额度已用完。请换一个账号，或等额度恢复。厂商没给恢复时间时，10 分钟后可以再试。":
    "This account has reached its limit. Choose another account or wait for the limit to reset. If the provider gave no reset time, you can try again in 10 minutes.",
  "这个任务的预算已用完。": "The budget for this task has run out.",
  "内容里疑似含有密钥，已阻止发送。请删除后重试。":
    "The content seems to contain a secret key, so it was not sent. Remove the key and try again.",
  "本会话已暂停，请先在循环控制里处理。": "This thread is paused. Deal with it in Loop control first.",
  "本会话已停止，请先在循环控制里处理。": "This thread was stopped. Deal with it in Loop control first.",
  "这条消息已不存在，请刷新话题。": "This message no longer exists. Refresh the thread.",
  "当前话题已切换，操作没有执行。": "You switched threads. Nothing was done.",
  "预览端口没有启动，请重启应用。": "The preview service did not start. Restart the app.",
  "文件不存在，或不允许预览（隐藏文件和密钥文件不会显示）。":
    "The file does not exist or cannot be previewed. Hidden files and key files are never shown.",
  "这是二进制文件，没有源码可看。": "This is a binary file, so there is no source to show.",
  "审查方和作者是同一家，请换另一家的模型。": "The reviewer and the author come from the same provider. Choose a model from another one.",
  "从型号名看不出审查模型是哪一家的，没有审查。请换一个型号，或改用厂商自己的通道。":
    "The model name does not show which vendor the reviewer is from, so nothing was reviewed. Choose another model or use the vendor's own provider.",
  "这个通道不能用来盲审。": "This provider cannot be used for blind review.",
  "项目还没有提交，没有可审查的内容。": "The project has no commits yet, so there is nothing to review.",
  "当前提交太大，一次审不完，没有给出结论。": "The current commit is too large to review in one go, so there is no verdict.",
  "审查模型没有回应，没有给出结论。请检查登录或额度，或换一个模型。":
    "The review model did not answer, so there is no verdict. Check sign-in and limits, or choose another model.",
  "这条写入请求已不存在，请刷新。": "This write request no longer exists. Refresh the list.",
  "这条写入请求已经处理过了。": "This write request has already been handled.",
  "这条写入属于另一个项目，请切换到对应项目后再处理。": "This write request belongs to another project. Switch to that project first.",
  "项目的记忆仓已变化，这条写入不能再批准，请拒绝。":
    "The project's memory store has changed, so this request can no longer be approved. Reject it.",
  "本项目记忆是只读，不能写入。请先把信任改为可读写。": "This project's memory is read-only. Set its trust level to read and write first.",
  "本项目记忆信任为拒绝，不能写入。": "Access to this project's memory is denied, so nothing can be written.",
  "内容里疑似含有密钥，已拒绝写入。": "The content seems to contain a secret key, so it was not saved.",
  "写入记忆失败，请稍后重试。": "The memory was not saved. Try again later.",
  "这条写入的主题已被你设为否决项，不能写入或批准。": "You vetoed this topic, so it cannot be written or approved.",
  "这个文件在项目中心里只读。": "This file is read-only in the project center.",
  "项目中心不能修改这个位置。": "The project center cannot change this location.",
  "文件路径不合法。": "The file path is not valid.",
  "路径里有符号链接，为安全起见已拒绝。": "The path contains a symbolic link, so it was refused for safety.",
  "文件超过大小上限（文本 512KB，图片 5MB）。": "The file is over the size limit (512 KB for text, 5 MB for images).",
  "这不是 UTF-8 文本，不能在这里编辑。": "This is not UTF-8 text, so it cannot be edited here.",
  "文件已不存在，请刷新。": "The file no longer exists. Refresh the list.",
  "规则文件刚被改过，请重新阅读后再确认信任。": "The rules file was just changed. Read it again before you trust it.",
  "备份被覆盖的版本失败，没有保存。": "The previous version could not be backed up, so nothing was saved.",
  "写入文件失败，没有保存。": "The file could not be written, so nothing was saved.",
  "操作没有通过执行日志检查，没有保存。": "The action failed the execution log check, so nothing was saved.",
  "项目中心出错，请稍后重试。": "Something went wrong in the project center. Try again later.",
  "同一分钟内的计划文件太多，请稍后再存。": "Too many plan files in the same minute. Save again shortly.",
  "请写任务，最多 20000 字。": "Describe the task in up to 20,000 characters.",
  "任务里含有评分结果或比赛证据的路径，会影响公平，请去掉。":
    "The task mentions paths to scores or match evidence, which would be unfair. Remove them.",
  "参赛者要有 2 到 4 位。": "Choose 2 to 4 contestants.",
  "参赛者和裁判只能用 Codex、Claude、Gemini 或 Antigravity，并填写模型。":
    "Contestants and the judge must use Codex, Claude, Gemini or Antigravity, with a model filled in.",
  "裁判不能用参赛的账号或模型，请换一位。": "The judge cannot use a contestant's account or model. Choose another.",
  "这个项目已经有一场比赛在进行，请等它结束或先停止。": "This project already has a match in progress. Wait for it to end or stop it first.",
  "这场比赛已经结束了。": "This match has already ended.",
  "比赛还没结束。": "The match has not ended yet.",
  "找不到这场比赛的记录。": "The record of this match was not found.",
  "这场比赛属于另一个项目，请先切换过去。": "This match belongs to another project. Switch to that project first.",
  "这份改动不在了，或者文件被改过，不能采用。": "These changes are gone or the file was edited, so they cannot be applied.",
  "你的项目从比赛开始后改到了同一处，没有采用，文件没有变化。":
    "Your project changed in the same place after the match began. Nothing was applied and no file changed.",
  "已经采用过一份，请先撤销，再换另一份。": "One set of changes is already applied. Undo it before applying another.",
  "这场比赛没有采用过改动。": "No changes from this match have been applied.",
  "采用之后你又改到了同一处，不能自动撤销，文件没有变化。":
    "You edited the same place after applying, so it cannot be undone automatically. No file changed.",
  "没有建成项目副本。": "The copy of the project could not be created.",
  "竞技场出错，请重试。": "Something went wrong in the arena. Try again.",
  "没有建成检查点，所以没有改动你的项目。": "A checkpoint could not be created, so your project was not changed.",
  "模型没有成功回复，具体原因见完整回复。": "The model did not give a usable reply. See the full reply for the reason.",
  "超过了限定时间。": "The time limit was reached.",
  "没有改动任何文件。": "No files were changed.",
  "回复里没有按格式写出文件，不算交卷。": "The reply did not contain files in the required format, so it does not count.",
  "回复没有写完就断了，不算交卷。": "The reply was cut off before the end, so it does not count.",
  "回复里有文件没写路径，不算交卷。": "A file in the reply has no path, so it does not count.",
  "回复里同一个文件写了两次，不算交卷。": "The reply wrote the same file twice, so it does not count.",
  "回复里的文件路径不在项目内，已拒绝。": "A file path in the reply is outside the project and was refused.",
  "改动里有符号链接或嵌套仓库，已拒绝。": "The changes include a symbolic link or a nested repository and were refused.",
  "没有整理出改动。": "The changes could not be collected.",
  "证据没有存下来，请检查磁盘空间。": "The evidence was not saved. Check your disk space.",
  "没有找到 HyperDive 程序。": "The HyperDive program was not found.",
  "请先选择要操作的应用。": "Choose the app to control first.",
  "目标应用没有打开，没有动鼠标和键盘。请先打开它。": "The app is not open. The mouse and keyboard were not touched. Open the app first.",
  "没能把目标应用切到最前面，没有动鼠标和键盘。请检查“辅助功能”权限。":
    "The app could not be brought to the front. The mouse and keyboard were not touched. Check the Accessibility permission.",
  "没能把目标应用切到最前面，为避免点错窗口，没有执行。":
    "The app could not be brought to the front. Nothing was done, to avoid clicking the wrong window.",
  "这个算式除以了零，没有执行。": "This sum divides by zero. Nothing was done.",
  "备忘录里没有能画图的画布，没有执行，也不会用表情或粘贴代替。":
    "Notes has no canvas to draw on. Nothing was done, and no emoji or pasted picture is used instead.",
  "应用里还有没保存的改动，没有执行。请先保存。": "The app has unsaved changes. Nothing was done. Save them first.",
  "读不到应用有没有保存，为避免丢失内容，没有执行。":
    "It is unclear whether the app has unsaved changes. Nothing was done, to avoid losing work.",
  "应用里还开着弹窗，没有执行。请先处理弹窗。": "The app has a dialog open. Nothing was done. Deal with the dialog first.",
  "上一个桌面任务还在进行，请等它结束。": "The previous desktop task is still running. Wait for it to end.",
  "超过 60 秒没有确认，已失效，操作没有执行。": "Not confirmed within 60 seconds, so it expired. Nothing was done.",
  "这次确认已经用过，没有重复执行。": "This confirmation was already used. The action was not repeated.",
  "这次操作已取消，没有执行。": "This action was cancelled. Nothing was done.",
  "操作已中断，这次确认已失效。请重新发起。": "The action was interrupted. Start again to request a new confirmation.",
  "项目或话题已经切换，操作没有执行。请重新发起。": "You switched projects or threads. Nothing was done. Start again.",
  "请在发起操作的那个窗口里确认。": "Confirm in the window where you started this action.",
  "这次确认已不存在，操作没有执行。请重新发起。": "This confirmation no longer exists. Nothing was done. Start again.",
  "操作没有完成。": "The action did not finish.",
  "最前面的窗口换了，操作已停下，没有看其他窗口的画面。": "Another window came to the front, so the task stopped. No other window was captured.",
  "画面连续几轮没有变化，操作已停下。": "The screen did not change for several rounds, so the task stopped.",
  "模型想了超过 24 秒，画面可能已经变了，所以没有照做。可以换一个更快的模型。":
    "The model took over 24 seconds and the screen may have changed, so its answer was not used. Try a faster model.",
  "轮数用完了还没做完，操作已停下。": "The task ran out of rounds before finishing and stopped.",
  "当前操作已中断。": "The current action was interrupted.",
  "模型说做完了，但没有一步操作让画面发生变化，不算完成。":
    "The model said it was done, but no action changed the screen, so this does not count as finished.",
  "网址不对，请填 http:// 或 https:// 开头的完整网址。":
    "This address is not valid. Enter a full address starting with http:// or https://.",
  "没有找到桌面版程序，打不开网页窗口。": "The desktop app was not found, so the web window cannot open.",
  "网页窗口没有打开。": "The web window did not open.",
  "网页窗口被关掉了，操作已停下。": "The web window was closed, so the task stopped.",
  "打开的窗口不是 Studio 的网页窗口，没有执行。": "The window that opened is not the Studio web window. Nothing was done.",
  "网页 20 秒没有加载完，没有执行。": "The page did not finish loading within 20 seconds. Nothing was done.",
  "操作做完了，但操作记录前后对不上，结果不可信，请自己检查。":
    "The task finished, but its record does not add up, so the result cannot be trusted. Check it yourself.",
  "任务描述太长，请缩短一些。": "The task description is too long. Shorten it.",
  "缺少“输入监控”权限，没法在你操作时让出键鼠，所以没有执行。请在系统设置里打开后重试。":
    "Input Monitoring permission is missing, so the task cannot yield control while you use the mouse. Nothing was done. Turn it on in System Settings and try again.",
  "监听你的鼠标和键盘时中断了，操作已停下。": "Watching your mouse and keyboard was interrupted, so the task stopped.",
  "找不到这个文件夹，请重新选择。": "This folder was not found. Choose it again.",
  "选中的不是文件夹。": "What you chose is not a folder.",
  "这个位置不能当作项目，例如系统目录、个人主目录或快捷链接。请选一个普通的项目文件夹。":
    "This location cannot be a project, for example a system folder, your home folder or a symbolic link. Choose a regular project folder.",
  "登记项目时出错，请重试。": "The project could not be added. Try again.",
  "项目已添加，但没能切换过去，请在左侧手动选择。": "The project was added but could not be opened. Select it on the left.",
  "同一任务、条件和轮次已经有一条内容不同的记录，没有覆盖。":
    "A record with the same task, condition and round but different content already exists. It was not overwritten.",
  "这条记录已经确认过，不能再改。": "This record is already confirmed and cannot be changed.",
  "这一项已经有数据，不能改成别的值。": "This field already has a value and cannot be changed.",
  "找不到这条记录，请刷新。": "This record was not found. Refresh the list.",
  "请选择一个结果再确认。": "Choose a result before confirming.",
  "“AK 去掉某步骤”要写明去掉的是哪一步。": "For “AK without a step”, say which step was removed.",
  "请填写任务编号。": "Enter a task ID.",
  "操作时间区间不合法。": "The time range is not valid.",
  "操作时间区间太多。": "There are too many time ranges.",
  "备注太长。": "The note is too long.",
  "模拟和真实数据不能混在一起统计。": "Simulated and real data cannot be counted together.",
  "效率账本读写失败，请稍后重试。": "The efficiency ledger could not be read or written. Try again later.",
  "真实项目的“验收通过”只能在“待你确认”里由你确认，请先登记为未验证。":
    "For real projects, only you can mark a record as passed, under “Waiting for you”. Add it as not verified first.",
  "效率账本里有记录读不出来，为了不让分母变小，暂停统计。请导出数据库排查。":
    "Some records in the efficiency ledger cannot be read. Totals are paused so the count is not understated. Export the database to investigate.",
  "模型名太长，最多 200 字。": "The model name is too long. The limit is 200 characters.",
  "检测功能还没接入（需要新版 HyperDive），这次没有检测，“实测可用”没有更新。":
    "This check is not available yet and needs a newer HyperDive. Nothing was checked and “Tested and working” was not updated.",
  "检测超过 5 秒没有结果，已停止。": "The check gave no result within 5 seconds and was stopped.",
  "HyperDive 没能启动，无法读取权限状态。": "HyperDive did not start, so permission status cannot be read.",
  "HyperDive 返回的权限信息读不出来。": "The permission details returned by HyperDive could not be read.",
  "没有这个权限项。": "There is no such permission.",
  "系统设置没有打开，请手动打开“隐私与安全性”。": "System Settings did not open. Open Privacy & Security yourself.",
  "只有 macOS 上才有这些权限设置。": "These permissions exist only on macOS.",
  "权限状态读取失败，请稍后重试。": "Permission status could not be read. Try again later.",
  "这个检查点的记录已损坏，为安全起见没有回滚任何内容。": "This checkpoint's record is damaged, so nothing was rolled back.",
  "这个检查点的快照在仓库里找不到了（可能被清理或换了仓库），没有回滚任何内容。": "This checkpoint's snapshot is no longer in the repository (it may have been cleaned up, or the repository was replaced), so nothing was rolled back.",
  "回滚前没能把进度存到磁盘，为防止崩溃后说不清状态，这次没有回滚。请稍后重试。": "The undo progress could not be saved to disk first, so the undo did not start (a crash would otherwise leave an unclear state). Try again later.",
  "这个检查点上次回滚中途中断，不会再次执行。请在检查点列表里查看可能写了一半的文件。": "The last undo of this checkpoint stopped partway and will not run again. See the checkpoint list for files that may be half-written.",
  "这个检查点属于另一个仓库或已移动的目录，没有回滚任何内容。": "This checkpoint belongs to another repository or a folder that has moved, so nothing was rolled back.",
  "文件在列出之后又被修改，没有覆盖。请刷新后再确认。": "The file changed after it was listed, so it was not overwritten. Refresh and check again.",
  "这个文件不能安全地恢复（路径不安全，或回滚前它可能不在版本管理里），没有改动。": "This file cannot be restored safely (unsafe path, or it may not have been tracked before the undo), so it was left as is.",
  "找不到这个检查点，或这个文件不在可恢复的列表里。": "This checkpoint was not found, or the file is not on the list that can be restored.",
  "这个检查点已经用过了，不能再次回滚。": "This checkpoint has already been used and cannot be rolled back again.",
  "对话没能回滚，所以文件一个都没动。请稍后重试。": "The conversation could not be rolled back, so no file was touched. Try again later.",
  "回滚没有完成，Git 返回了错误。": "The undo did not finish because Git returned an error.",
  "这个检查点不属于当前话题。": "This checkpoint does not belong to the current topic.",
  "Git 正被其他程序使用，请稍后重试。": "Git is being used by another program. Try again later.",
  "还没有可用的账号或模型。请先在「设置 → 账号与 API」接入账号或配置本地/自定义 API。":
    "No account or model is ready yet. Connect an account or configure a local/custom API in Settings -> Accounts & API.",
  "不支持的模型通道。请先在输入框下方选择已接入的账号或自定义 API。":
    "Unsupported model provider. Pick a connected account or custom API below the message box.",
  "还没有可用的模型。请先在输入框下方选一个账号和模型，再问一次。":
    "No model is selected yet. Pick an account and model below the message box, then ask again.",
  "模型 3 分钟内没有回答，已停止。请再试一次，或换一个模型。":
    "The model did not answer within 3 minutes and was stopped. Try again or pick another model.",
  "模型没有给出回答。请检查账号是否已登录、额度是否够用，再试一次。":
    "The model gave no answer. Check that the account is signed in and has quota left, then try again.",
  "没有可用的排行榜数据，无法自动选模型。": "There is no usable leaderboard data, so no model could be chosen automatically.",
  "HyperDive 未开启。请先点击左下角 HyperDive 图标打开开关，再让模型操作桌面应用。":
    "HyperDive is off. Turn on the HyperDive switch in the bottom-left corner before letting a model control desktop apps.",
  "请先选用已存在的文件夹。": "Choose an existing folder first.",
  "缺少可预览的文本或内容过长。": "Missing previewable text or the content is too long.",
  "文件路径无效。": "The file path is invalid.",
  "本轮未开放项目外文件授权。": "Out-of-project file authorization is not enabled for this turn.",
  "host_access 必须是布尔值。": "host_access must be a boolean.",
  "本轮无法申请本机命令授权。": "Host command authorization cannot be requested in this turn.",
  "指定的 cwd 不可用。": "The specified working directory (cwd) is unavailable.",
  "cwd 无效。": "The working directory (cwd) is invalid.",
  "执行前工作目录发生变化。": "The working directory changed before execution.",
  "本轮不支持项目外授权，未执行。": "Out-of-project authorization is not supported in this turn. Nothing was executed.",
  "路径格式无效。": "The path format is invalid.",
  "无法确认本机用户目录。": "Unable to determine the local user home directory.",
  "系统目录、凭据或受保护的文件不可访问。": "System directories, credentials, or protected files cannot be accessed.",
  "请单独发送 open -a 加应用名，或 open 加一个 http(s) 网页地址。": "Run open -a with a single app name, or open with a single http(s) URL."
} as const;
