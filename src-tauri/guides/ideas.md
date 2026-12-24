# 记录想法

结合当前请求和上文提炼标题与必要背景，指代不清时先询问。「资料库 → 想法」在工作区内共享，勿写私信或凭据。只记录，不启动实施。

1. 用 `idea_list {query}` 查关键词，`idea_get {id}` 核对候选的正文、项目与 `revision`。
2. 无匹配用 `idea_create {title,body?,project_id?}`。默认关联当前普通项目，通用想法传 `project_id:""`。指定项目时用普通项目 ID。
3. 核对项目和目标，确属同一想法且有新信息时用 `idea_update {id,revision,append}` 追加，改写全文才传 `body`。版本冲突先重读再合并。已有相同内容直接告知，不重复写入。

查询用 `workspace_read`，保存用 `workspace_write`，请求号放外层。保存后简短说明标题和归属。
