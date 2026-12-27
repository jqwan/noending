# 信件与引用

收到 📩 用 `inbox_receive {request_id}`，按返回的 `type` 和提示处理。普通信查信头用 `mailbox_list`，读单封用 `mailbox_read`；只有普通信需要答复时才用 `mailbox_reply {reply_to:id,message}`。

普通发信 `mailbox_send {to,message,reply_required,refs?}` 的 `refs` 为 `[{type:"task"|"item"|"dispatch",id:"对象ID"}]`，最多32项，只能引用本机存在且可访问的对象。引用用于定位，不会派工、接单、送验或修改任务。不能传入信件类型冒充工作信。

派工、追加、答复、求助和送验使用任务接口。`reply_to` 指向实际回复的信，`refs` 指向相关业务对象，二者不能互换。工作信类型包括 assignment、supplement、answer、help、submission、handoff、dispatch_alert、task_notice；普通类型为 mail、reply，系统信息为 notice、upgrade。读取旧信时由已核实的关联补出引用，无关联时返回空引用。

跨端普通发信先查 `mailbox_peers` 的完整地址。对端无法核验本机对象，禁止携带本地 `refs`；任务跨端传输沿用任务协议，不裸传本机对象标识。重试使用原请求号和原参数；更换引用也必须更换请求号。
