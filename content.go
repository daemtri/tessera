package main

import "fmt"

const (
	CompanyName       = "贵州馨抚网络科技有限公司贵阳第二分公司"
	ParentCompany     = "贵州馨抚网络科技有限公司"
	BrandName         = "馨抚科技"
	BrandEn           = "XINFU TECHNOLOGY"
	CreditCode        = "91520102MAKRN3DA6F"
	ICPNumber         = "黔ICP备2026025921号-1"
	ICPURL            = "https://beian.miit.gov.cn/"
	CompanyType       = "有限责任公司分公司（自然人独资）"
	PersonInCharge    = "陆勇"
	EstablishedDate   = "2026 年 11 月 09 日"
	EstablishedISO    = "2026-11-09"
	RegAuthority      = "贵阳市南明区市场监督管理局"
	RegAuthorityShort = "南明区市场监督管理局"
	Address           = "贵州省贵阳市南明区太慈桥街道太慈桥车水路11号中国铁建国际城A2组团地下室负1层24号[太慈办事处]"
	AddressPlain      = "贵州省贵阳市南明区太慈桥街道太慈桥车水路 11 号中国铁建国际城 A2 组团地下室负 1 层 24 号"
	AddressShort      = "贵阳市南明区太慈桥街道 · 中国铁建国际城 A2 组团"
	Tagline           = "让技术有温度，让增长有回响。"
	KeywordsLine      = "软件开发 · 系统集成 · 数据服务 · 信息技术咨询 · 数字营销 · 数字文创 · 咨询培训 · 会展策划"
)

// Service describes one of the six service directions shown on the website.
type Service struct {
	ID        string
	No        string
	Kicker    string
	Title     string
	Short     string
	Lead      string
	Body      string
	Note      string
	Icon      string
	Size      string
	Tone      string
	HomeTags  []string
	Tags      []string
	Points    []string
	Scenarios []string
}

var services = []Service{
	{
		ID: "software", No: "01", Kicker: "SOFTWARE & INTEGRATION",
		Title: "软件定制与系统集成",
		Short: "把业务流程，变成好用的系统。",
		Lead:  "把业务流程，变成好用的系统。",
		Body:  "不从“炫技”出发，而从每天真实发生的工作出发：哪些环节重复劳动？哪些数据反复搬运？哪些系统彼此孤立？我们据此设计软件与集成方案，让技术真正减轻负担。",
		Note:  "具体功能、交付物与服务边界以双方签署的合同约定为准。",
		Icon:  "code", Size: "feature", Tone: "dark",
		HomeTags: []string{"软件定制", "系统集成", "网络技术", "软件销售"},
		Tags:     []string{"软件开发", "软件销售", "信息系统集成", "计算机系统服务", "网络技术服务"},
		Points: []string{
			"软件定制开发与软件销售：企业官网、业务管理平台、线上服务窗口、小程序与 H5 应用等。",
			"信息系统集成与计算机系统服务：整合业务系统与数据流程，提供计算机系统运行支持。",
			"网络技术服务：企业网络环境规划、部署与运行维护支持。",
		},
		Scenarios: []string{
			"线下流程依赖表格和纸质单据，希望搬到线上",
			"多个系统各自为政，数据需要反复录入",
			"官网或线上服务窗口陈旧，需要升级改版",
			"缺少稳定的技术团队，需要长期运维支持",
		},
	},
	{
		ID: "data", No: "02", Kicker: "DATA & CONSULTING",
		Title: "数据服务与技术咨询",
		Short: "让数据看得懂，让技术选得对。",
		Lead:  "让数据看得懂，让技术选得对。",
		Body:  "数字化不是买更多工具，而是让数据与业务目标对齐。我们从信息化现状梳理入手，帮助企业找到值得优先解决的问题，再以合适的数据服务与技术方案落地。",
		Note:  "数据服务方案遵循相关法律法规及数据合规要求，具体服务内容以合同约定为准。",
		Icon:  "data", Size: "data", Tone: "light",
		HomeTags: []string{"互联网数据服务", "大数据服务", "技术咨询", "数字技术"},
		Tags:     []string{"互联网数据服务", "大数据服务", "信息技术咨询服务", "数字技术服务"},
		Points: []string{
			"互联网数据服务与大数据服务：围绕业务场景提供数据采集、整理、分析及可视化应用方案。",
			"信息技术咨询服务：信息化现状诊断、技术选型评估、系统规划与实施路径建议。",
			"数字技术服务：配合数字化应用提供工具选型、部署与技术支持。",
		},
		Scenarios: []string{
			"数据散落在表格和多个系统中，难以汇总",
			"管理层缺少直观的经营数据看板",
			"技术投入方向不清晰，需要专业评估",
			"系统建设前需要梳理需求与实施路径",
		},
	},
	{
		ID: "marketing", No: "03", Kicker: "DIGITAL MARKETING",
		Title: "数字营销与广告传播",
		Short: "让品牌被看见，更被记住。",
		Lead:  "让品牌被看见，更被记住。",
		Body:  "把营销目标翻译成清晰的策略与内容，再用合适的渠道触达目标人群。从一句主张、一张海报到一次整合传播，我们关注创意，也关注转化路径。",
		Note:  "广告发布渠道、审核结果与传播效果受媒体政策及市场因素影响，具体服务与投放以合同约定为准。",
		Icon:  "megaphone", Size: "std", Tone: "light",
		HomeTags: []string{"营销策划", "数字广告", "广告制作", "广告发布"},
		Tags:     []string{"市场营销策划", "数字广告设计、代理", "广告设计、代理", "广告制作", "广告发布"},
		Points: []string{
			"市场营销策划：品牌传播主题、整合营销方案与阶段执行规划。",
			"数字广告设计、代理与广告设计、代理：线上广告创意设计、投放策略建议与代理执行。",
			"广告制作与广告发布：平面及数字广告物料制作，按媒体规则执行发布。",
		},
		Scenarios: []string{
			"品牌形象需要系统升级",
			"新产品或新服务准备进入市场",
			"线上内容零散，缺少统一主张",
			"节点营销或活动传播需要整体策划",
		},
	},
	{
		ID: "creative", No: "04", Kicker: "DIGITAL CREATIVE",
		Title: "数字文创与内容服务",
		Short: "用数字内容，讲出品牌的温度。",
		Lead:  "用数字内容，讲出品牌的温度。",
		Body:  "好的内容不是信息的堆叠，而是让人愿意停下来。我们围绕品牌故事与业务场景，策划数字文化创意内容，让专业的内容变得更亲切、更好理解。",
		Note:  "内容发布与传播涉及的许可项目（如网络文化经营、广播电视节目制作经营等）须经批准后另行开展。",
		Icon:  "spark", Size: "std", Tone: "sage",
		HomeTags: []string{"数字文创内容", "内容策划", "数字技术"},
		Tags:     []string{"数字文化创意内容应用服务", "数字技术服务", "广告设计", "广告制作"},
		Points: []string{
			"数字文化创意内容应用服务：品牌数字内容策划、线上数字展示内容与传播内容创意落地。",
			"数字技术服务：配合内容呈现的轻量化数字工具与技术支持。",
			"广告设计与广告制作：品牌视觉物料与宣传内容制作。",
		},
		Scenarios: []string{
			"品牌缺少统一、持续的内容表达",
			"专业的产品或服务难以讲清楚",
			"线上展示内容陈旧，希望焕新",
			"需要成体系的数字内容资产",
		},
	},
	{
		ID: "consulting", No: "05", Kicker: "CONSULTING & TRAINING",
		Title: "企业咨询与教育培训",
		Short: "把问题理清，把方法留给团队。",
		Lead:  "把问题理清，把方法留给团队。",
		Body:  "外部工具可以采购，但组织的能力需要慢慢长出来。我们以管理咨询与业务培训为抓手，帮助团队统一认知、理顺流程，并把方法沉淀为可复用的工作习惯。",
		Note:  "涉及需取得许可或专项资质的教育培训、职业技能培训、认证鉴定等业务不在我们的服务范围内。",
		Icon:  "compass", Size: "std", Tone: "peach",
		HomeTags: []string{"管理咨询", "业务培训", "教育咨询", "招生辅助"},
		Tags:     []string{"企业管理咨询", "业务培训", "教育咨询服务", "招生辅助服务", "信息咨询服务"},
		Points: []string{
			"企业管理咨询：围绕组织协作、业务流程与运营管理提供咨询与改进建议。",
			"信息咨询服务（不含许可类信息咨询服务）：提供企业经营管理相关的一般信息咨询。",
			"教育咨询服务（不含涉许可审批的教育培训活动）：提供学习规划、升学路径等非许可类咨询。",
			"业务培训（不含教育培训、职业技能培训等需取得许可的培训）：提供企业内部业务培训与岗位能力提升课程。",
			"招生辅助服务：为院校或教育机构提供招生宣传与流程协助等辅助服务。",
		},
		Scenarios: []string{
			"管理制度和流程难以落地",
			"团队业务能力参差不齐，需要系统培训",
			"信息化系统上线后，员工不会用、用不好",
			"教育机构需要合规的招生辅助支持",
		},
	},
	{
		ID: "events", No: "06", Kicker: "EVENTS & INTEGRATION",
		Title: "会展活动与综合策划",
		Short: "每一次相聚，都值得被认真策划。",
		Lead:  "每一次相聚，都值得被认真策划。",
		Body:  "从会议展览到企业团建，从市场调查到人力与营销的整合支持，我们用项目化方式管理目标、预算、进度与现场执行，让活动有章法，让投入有回响。",
		Note:  "人力资源服务不含职业中介活动与劳务派遣服务；出国办展须经相关部门审批。",
		Icon:  "calendar", Size: "full", Tone: "forest",
		HomeTags: []string{"会议及展览服务", "体验式拓展", "市场调查（不含涉外调查）", "综合策划"},
		Tags:     []string{"会议及展览服务", "体验式拓展活动及策划", "市场调查（不含涉外调查）", "人力资源服务", "市场营销策划"},
		Points: []string{
			"会议及展览服务：会议、展览的策划与执行（出国办展须经相关部门审批）。",
			"体验式拓展活动及策划：企业团建、体验式学习与拓展活动策划执行。",
			"市场调查（不含涉外调查）：市场需求、用户反馈与品牌认知等调查分析。",
			"人力资源服务（不含职业中介活动、劳务派遣服务）：提供人力资源相关的咨询与支持服务。",
			"市场营销策划：活动与品牌传播的整合策划。",
		},
		Scenarios: []string{
			"年度会议、经销商大会或行业展会",
			"团队凝聚力建设与体验式培训",
			"新市场进入前的调研与判断",
			"营销活动缺少整体规划与执行抓手",
		},
	},
}

// ScopeItem is a general business scope item with its sequence number.
type ScopeItem struct {
	No   int
	Text string
}

// ScopeGroup groups general items by business direction for readability.
type ScopeGroup struct {
	No    string
	Title string
	Items []ScopeItem
}

// generalScopeGroups is a reading-friendly grouping of the 24 general items.
// The verbatim registered text is kept in ScopeRaw.
var generalScopeGroups = []struct {
	Title string
	Items []string
}{
	{"软件与系统", []string{"软件开发", "软件销售", "计算机系统服务", "信息系统集成服务", "网络技术服务"}},
	{"数据与技术", []string{"互联网数据服务", "大数据服务", "信息技术咨询服务", "数字技术服务"}},
	{"广告与营销", []string{"数字广告设计、代理", "广告设计、代理", "广告制作", "广告发布", "市场营销策划"}},
	{"数字文创", []string{"数字文化创意内容应用服务"}},
	{"咨询与培训", []string{"信息咨询服务（不含许可类信息咨询服务）", "企业管理咨询", "教育咨询服务（不含涉许可审批的教育培训活动）", "业务培训（不含教育培训、职业技能培训等需取得许可的培训）", "招生辅助服务"}},
	{"会展与综合", []string{"会议及展览服务（出国办展须经相关部门审批）", "体验式拓展活动及策划", "市场调查（不含涉外调查）", "人力资源服务（不含职业中介活动、劳务派遣服务）"}},
}

var licensedScope = []string{
	"第二类增值电信业务",
	"网络文化经营",
	"广播电视节目制作经营",
	"出版物批发",
	"出版物零售",
	"出版物互联网销售",
}

// ScopeRaw is the registered business scope, transcribed from the business license.
const ScopeRaw = "法律、法规、国务院决定规定禁止的不得经营；法律、法规、国务院决定规定应当许可（审批）的，经审批机关批准后凭许可（审批）文件经营；法律、法规、国务院决定规定无需许可（审批）的，市场主体自主选择经营。一般项目：软件开发；互联网数据服务；信息技术咨询服务；计算机系统服务；信息系统集成服务；网络技术服务；软件销售；大数据服务；信息咨询服务（不含许可类信息咨询服务）；企业管理咨询；教育咨询服务（不含涉许可审批的教育培训活动）；招生辅助服务；业务培训（不含教育培训、职业技能培训等需取得许可的培训）；数字广告设计、代理；广告制作；人力资源服务（不含职业中介活动、劳务派遣服务）；市场营销策划；会议及展览服务（出国办展须经相关部门审批）；体验式拓展活动及策划；市场调查（不含涉外调查）；广告发布；广告设计、代理；数字文化创意内容应用服务；数字技术服务。（除依法须经批准的项目外，凭营业执照依法自主开展经营活动）许可项目：第二类增值电信业务；网络文化经营；广播电视节目制作经营；出版物批发；出版物零售；出版物互联网销售。（依法须经批准的项目，经相关部门批准后方可开展经营活动，具体经营项目以相关部门批准文件或许可证件为准）"

func buildScopeGroups() []ScopeGroup {
	groups := make([]ScopeGroup, 0, len(generalScopeGroups))
	n := 0
	for i, g := range generalScopeGroups {
		items := make([]ScopeItem, 0, len(g.Items))
		for _, text := range g.Items {
			n++
			items = append(items, ScopeItem{No: n, Text: text})
		}
		groups = append(groups, ScopeGroup{No: fmt.Sprintf("%02d", i+1), Title: g.Title, Items: items})
	}
	return groups
}

func generalScopeCount() int {
	n := 0
	for _, g := range generalScopeGroups {
		n += len(g.Items)
	}
	return n
}

func interestOptions() []string {
	opts := make([]string, 0, len(services)+2)
	for _, s := range services {
		opts = append(opts, s.Title)
	}
	opts = append(opts, "许可项目咨询", "其他合作")
	return opts
}

// Step is a process step.
type Step struct {
	No    string
	Title string
	Text  string
}

var processSteps = []Step{
	{"01", "需求洞察", "一次深入的沟通，明确目标、范围与优先级，形成需求共识。"},
	{"02", "方案共创", "输出服务方案、功能清单、里程碑与报价建议，双方确认后启动。"},
	{"03", "敏捷交付", "按阶段推进与验收，关键节点同步进展，及时响应调整。"},
	{"04", "运营陪伴", "交付不是终点，按约定提供技术支持、迭代优化与持续服务。"},
}

// Principle is a way-of-working item.
type Principle struct {
	No    string
	Title string
	Text  string
}

var principles = []Principle{
	{"01", "先听懂，再动手", "不急着套模板。先梳理业务、用户与约束条件，再给出真正匹配的解决方案。"},
	{"02", "全链条，少折返", "软件、数据、内容、营销、培训与会展能力在同一团队内协同，减少沟通损耗。"},
	{"03", "过程透明，可追踪", "关键节点、交付物与时间表写进计划，进展可追踪，变更可评估。"},
	{"04", "合规先行，守边界", "严格在登记经营范围内开展业务；许可项目按规定取得批准后再开展。"},
}

// ValueItem is a corporate value on the about page.
type ValueItem struct {
	Char  string
	Title string
	Text  string
}

var brandChars = []ValueItem{
	{"馨", "以诚相待", "“馨”是温度，也是口碑。我们把每一次沟通、每一份交付，都当作长期关系的起点。"},
	{"抚", "以专回应", "“抚”是理解，也是回应。先听懂问题，再用专业把复杂的事情理顺、做实。"},
	{"数", "以智赋能", "“数”是工具，也是桥梁。让技术、内容与业务同频，让增长可持续、可复盘。"},
}

var values = []Principle{
	{"01", "客户视角", "先理解业务问题，再谈解决方案；不卖不需要的东西，不做看不懂的承诺。"},
	{"02", "务实交付", "少说概念，多看结果。把目标拆成可执行、可验收的里程碑。"},
	{"03", "协同共生", "跨专业协作，对最终结果负责，而不是只对各自环节负责。"},
	{"04", "合规透明", "守边界、讲清楚、可追溯；报价、范围与变更都明明白白。"},
}
