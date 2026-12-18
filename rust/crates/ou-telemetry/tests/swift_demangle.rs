//! Swift names as a person reads them (#9922): every expected name is what the Swift
//! toolchain's own `swift-demangle --simplified` prints for that symbol, as Node's
//! `SwiftDemangle.test.ts` pins them:
//!
//! - `SIMPLIFIED_MANGLINGS`: lines of `swift/test/Demangle/Inputs/simplified-manglings.txt`.
//! - `MANGLINGS`: symbols from `swift/test/Demangle/Inputs/manglings.txt`, with what
//!   swift-demangle 6.3.3 `--simplified` prints for them.
//! - `APP_CODE` and the rest: symbols swiftc 6.3.3 emitted for app-shaped Swift.
//!
//! Where the real tool prints a name for a construct the port does not read, or prints
//! something that is not one name, `None` is expected: a frame then shows its raw symbol.

use ou_telemetry::swift_demangle::{demangle_swift_symbol, to_apple_symbol_display_name};

const SIMPLIFIED_MANGLINGS: &[(&str, &str)] = &[
    ("_$S3abc6testityySiFTm", "testit(_:)"),
    ("_$S4main4TestC1xACSi_tc6_PRIV_Llfc", "Test.init(x:)"),
    ("_$s4main1fSiyYaFTQ0_", "f()"),
    ("_$s4main1fSiyYaFTY0_", "f()"),
];

const MANGLINGS: &[(&str, &str)] = &[
    ("_$s3foo3barC3bas3zimyAaEC_tFTo", "@objc bar.bas(zim:)"),
    ("_$sSC3fooyS2d_SdtFTO", "@nonobjc foo(_:_:)"),
    ("_$S3foo3barC3bas3zimyAaEC_tFTo", "@objc bar.bas(zim:)"),
    ("_$SSC3fooyS2d_SdtFTO", "@nonobjc foo(_:_:)"),
    ("$s4main3fooyySiFyyXEfU_TA.1", "partial apply for closure #1 in foo(_:)"),
    ("$s4main8MyStructV3fooyyFAA1XV_Tg5.foo", "specialized MyStruct.foo()"),
    ("_$Ss17MutableCollectionP1asAARzs012RandomAccessB0RzsAA11SubSequences013BidirectionalB0PRpzsAdHRQlE06rotatecD015shiftingToStart5Indexs01_A9IndexablePQzAN_tFAKs01_M4BasePQzAQcfU_", "closure #1 in MutableCollection<A>.rotateRandomAccess(shiftingToStart:)"),
    ("_$S3foo6testityyyyc_yyctF1a1bTf3pfpf_n", "specialized testit(_:_:)"),
    ("_$Ss10DictionaryV3t17E6Index2V1loiySbAEyxq__G_AGtFZ", "static Dictionary.Index2.< infix(_:_:)"),
    ("_$S8mangling14varargsVsArray3arr1nySid_SStF", "varargsVsArray(arr:n:)"),
    ("_$S8mangling14varargsVsArray3arr1nySaySiG_SStF", "varargsVsArray(arr:n:)"),
    ("_$S8mangling14varargsVsArray3arr1nySaySiGd_SStF", "varargsVsArray(arr:n:)"),
    ("_$S8mangling14varargsVsArray3arrySid_tF", "varargsVsArray(arr:)"),
    ("_$S8mangling14varargsVsArray3arrySaySiGd_tF", "varargsVsArray(arr:)"),
    ("_$S10Foundation11MeasurementV12SimulatorKitSo9UnitAngleCRszlE11OrientationO2eeoiySbAcDEAGOyAF_G_AKtFZ", "static Measurement<A>.Orientation.== infix(_:_:)"),
    ("_$S4test6testitySiyt_tF", "testit(_:)"),
    ("$s4Test5ProtoP8IteratorV10collectionAEy_qd__Gqd___tcfc", "Proto.Iterator.init(collection:)"),
    ("$s4test3fooV4blahyAA1SV1fQryFQOy_Qo_AHF", "foo.blah(_:)"),
    ("$s1A1gyyxlFx_qd__t_Ti5", "specialized g<A>(_:)"),
    ("$s4Test6testityyxlFAA8MystructV_TB5", "specialized testit<A>(_:)"),
    ("$sSUss17FixedWidthIntegerRzrlEyxqd__cSzRd__lufCSu_SiTg5", "specialized UnsignedInteger<>.init<A>(_:)"),
    ("$s4test7genFuncyyx_q_tr0_lFSi_SbTtt1g5", "specialized genFunc<A, B>(_:_:)"),
    ("$s4test3StrCACycfC", "Str.__allocating_init()"),
    ("$s18keypaths_inlinable13KeypathStructV8computedSSvpACTKq", "key path getter for KeypathStruct.computed : KeypathStruct, serialized"),
    ("$s17property_wrappers10WithTuplesV9fractionsSd_S2dtvpfP", "property wrapper backing initializer of WithTuples.fractions"),
    ("$s16property_wrapper8MyStructV1xSivpfF", "property wrapped field init accessor of MyStruct.x"),
    ("$s4main6myFuncyyF1xL_SivpfF", "property wrapped field init accessor of x #1 in myFunc()"),
    ("$sSo17OS_dispatch_queueC4sync7executeyyyXE_tFTOTA", "partial apply for @nonobjc OS_dispatch_queue.sync(execute:)"),
    ("$s7example1fyyYaF", "f()"),
    ("$s7example1fyyYaKF", "f()"),
    ("$s4main20receiveInstantiationyySo34__CxxTemplateInst12MagicWrapperIiEVzF", "receiveInstantiation(_:)"),
    ("$s4main19returnInstantiationSo34__CxxTemplateInst12MagicWrapperIiEVyF", "returnInstantiation()"),
    ("$s5async1hyyS2iYbXEF", "h(_:)"),
    ("$s5Actor02MyA0C17testAsyncFunctionyyYaKFTY0_", "MyActor.testAsyncFunction()"),
    ("$s5Actor02MyA0C17testAsyncFunctionyyYaKFTQ1_", "MyActor.testAsyncFunction()"),
    ("$s4test10returnsOptyxycSgxyScMYccSglF", "returnsOpt<A>(_:)"),
    ("$s1t10globalFuncyyAA7MyActorCYiF", "globalFunc(_:)"),
    ("$s1t1fyyFSiAA3StrVcs7KeyPathCyADSiGcfu_SiADcfu0_33_556644b740b1b333fecb81e55a7cce98ADSiTf3npk_n", "specialized implicit closure #2 in implicit closure #1 in f()"),
    ("$s4test3FooVAAyyAA1P_pF", "Foo.test(_:)"),
    ("$s12typed_throws15rethrowConcreteyyAA7MyErrorOYKF", "rethrowConcrete()"),
    ("$s3red3use2fnySiyYAXE_tF", "use(fn:)"),
    ("$s4testAAyAA5KlassC_ACtACnYTF", "test(_:)"),
    ("$s5test24testyyAA5KlassCnYuF", "test(_:)"),
    ("$s4testA2A5KlassCyYTF", "test()"),
    ("$s4null19transferAsyncResultAA16NonSendableKlassCyYaYTF", "transferAsyncResult()"),
    ("$s5assoc6ncIteryyxAA1PRzlF", "ncIter<A>(_:)"),
    ("$s5assoc12bothCopyableyyxAA1PRzs0C08IteratorRpzlF", "bothCopyable<A>(_:)"),
    ("$s3red7MyActorC3runyxxyYaKACYcYTXEYaKlFZ", "static MyActor.run<A>(_:)"),
    ("$s3red7MyActorC3runyxxyYaKYCXEYaKlFZ", "static MyActor.run<A>(_:)"),
];

const APP_CODE: &[(&str, &str)] = &[
    ("$s5MyApp18CartViewControllerC8checkoutyyF", "CartViewController.checkout()"),
    ("$s5MyApp4CartV3add4item8quantityyAA4ItemV_SitF", "Cart.add(item:quantity:)"),
    ("$s5MyApp4CartV3addyyAA4ItemVF", "Cart.add(_:)"),
    ("$s5MyApp4CartV6remove_3allyAA4ItemV_SbtF", "Cart.remove(_:all:)"),
    ("$s5MyApp18CartViewControllerC6update_4with3andySi_SSSaySiGztF", "CartViewController.update(_:with:and:)"),
    ("$s5MyApp18CartViewControllerC4cart_6didAdd8quantityyAA0C0V_AA4ItemVSitF", "CartViewController.cart(_:didAdd:quantity:)"),
    ("$s5MyApp8topLevelyS2i_SitF", "topLevel(_:_:)"),
    ("$s5MyApp8variadic_5labelS2id_SStF", "variadic(_:label:)"),
    ("$s5MyApp6tuples_5pointS2i_SSt_Sd1x_Sd1yttF", "tuples(_:point:)"),
    ("$s5MyApp13withCallbacks7success7failureyySic_ys5Error_pctF", "withCallbacks(success:failure:)"),
    ("$s5MyApp12existentialsyyyp_yXlAA5Shape_s23CustomStringConvertibleps5Error_pSgtF", "existentials(_:_:_:_:)"),
    ("$s5MyApp4metayyAA4CartVm_ypXpAA5Shape_pXptF", "meta(_:_:_:)"),
    ("$s5MyApp9optionalsyShySiGSiSg_SaySSGSgSDySiAEGtF", "optionals(_:_:_:)"),
    ("$s5MyApp8sendableyyyyYbcF", "sendable(_:)"),
    ("$s5MyApp9mainActoryyyyScMYccF", "mainActor(_:)"),
    ("$s5MyApp12asyncClosureyySiyYaKcF", "asyncClosure(_:)"),
    ("$s5MyApp11autoclosureyS2byXKF", "autoclosure(_:)"),
    ("$s5MyApp11typedThrowsSiyAA13CheckoutErrorOYKF", "typedThrows()"),
    ("$s5MyApp14inoutAndSharedyySiz_SShSaySiGntF", "inoutAndShared(_:_:_:)"),
    ("$s5MyApp18CartViewControllerC4loadyyKF", "CartViewController.load()"),
    ("$s5MyApp18CartViewControllerC5fetch2idS2i_tYaKF", "CartViewController.fetch(id:)"),
    ("$s5MyApp18CartViewControllerC5fetch2idS2i_tYaKFTQ0_", "CartViewController.fetch(id:)"),
    ("$s5MyApp18CartViewControllerC7refreshyyYaFTY2_", "CartViewController.refresh()"),
    ("$s5MyApp4BankC7deposityySiYaFTY0_", "Bank.deposit(_:)"),
    ("$s5MyApp9ViewModelC7refreshyyYaF", "ViewModel.refresh()"),
    ("$s5MyApp18CartViewControllerC4makeACyFZ", "static CartViewController.make()"),
    ("$s5MyApp18CartViewControllerC6createACyFZ", "static CartViewController.create()"),
    ("$s5MyApp18CartViewControllerC4kindSSvgZ", "static CartViewController.kind.getter"),
    ("$s5MyApp6AnimalC4make5namedACXDSS_tFZ", "static Animal.make(named:)"),
    ("$s5MyApp4CartV2eeoiySbAC_ACtFZ", "static Cart.== infix(_:_:)"),
    ("$s5MyApp3ltgoiyS2i_SitF", "<~> infix(_:_:)"),
    ("$s5MyApp2ppoPyySizF", "++ postfix(_:)"),
    ("$s5MyApp4ItemV23__derived_struct_equalsySbAC_ACtFZ", "static Item.__derived_struct_equals(_:_:)"),
    ("$s5MyApp4CartVACycfC", "Cart.init()"),
    ("$s5MyApp18CartViewControllerCACycfC", "CartViewController.__allocating_init()"),
    ("$s5MyApp18CartViewControllerCACycfc", "CartViewController.init()"),
    ("$s5MyApp18CartViewControllerC4nameACSgSS_tcfC", "CartViewController.__allocating_init(name:)"),
    ("$s5MyApp4ItemV4name5priceACSS_SdtcfC", "Item.init(name:price:)"),
    ("$s5MyApp5OuterV5InnerV1t1uAEyx_qd__Gx_qd__tcfC", "Outer.Inner.init(t:u:)"),
    ("$s5MyApp9DirectionO8rawValueACSgSS_tcfC", "Direction.init(rawValue:)"),
    ("$s5MyApp7ProfileV4fromACs7Decoder_p_tKcfC", "Profile.init(from:)"),
    ("$s5MyApp18CartViewControllerCfd", "CartViewController.deinit"),
    ("$s5MyApp18CartViewControllerCfD", "CartViewController.__deallocating_deinit"),
    ("$s5MyApp18CartViewControllerCfE", "CartViewController.__ivar_destroyer"),
    ("$s5MyApp6UniqueVfD", "Unique.deinit"),
    ("$s5MyApp18CartViewControllerC4cartAA0C0Vvg", "CartViewController.cart.getter"),
    ("$s5MyApp18CartViewControllerC4cartAA0C0Vvs", "CartViewController.cart.setter"),
    ("$s5MyApp18CartViewControllerC4cartAA0C0VvM", "CartViewController.cart.modify"),
    ("$s5MyApp18CartViewControllerC4cartAA0C0VvM.resume.0", "CartViewController.cart.modify"),
    ("$s5MyApp18CartViewControllerC5totalSivw", "CartViewController.total.willset"),
    ("$s5MyApp18CartViewControllerC5totalSivW", "CartViewController.total.didset"),
    ("$s5MyApp18CartViewControllerC5titleSSvg", "CartViewController.title.getter"),
    ("$s5MyApp18CartViewControllerC8delegateAA0C8Delegate_pSgvg", "CartViewController.delegate.getter"),
    ("$s5MyApp4CartV6sharedACvgZ", "static Cart.shared.getter"),
    ("$s5MyApp4CartV6sharedACvMZ", "static Cart.shared.modify"),
    ("$s5MyApp4CartV6sharedACvau", "Cart.shared.unsafeMutableAddressor"),
    ("$s5MyApp9Settings2O5themeSSvWZ", "static Settings2.theme.didset"),
    ("$s5MyApp13globalCounterSivau", "globalCounter.unsafeMutableAddressor"),
    ("$s5MyApp12PaymentStateO6isPaidSbvg", "PaymentState.isPaid.getter"),
    ("$s5MyApp3BoxC11descriptionSSvg", "Box.description.getter"),
    ("$s5MyApp11ContentViewV4bodyQrvg", "ContentView.body.getter"),
    ("$s5MyApp8SettingsV7_volume33_F95563869034D81C4E169CAB9B06CBBFLLAA7ClampedVvg", "Settings._volume.getter"),
    ("$s5MyApp18CartViewControllerCyAA4ItemVSgSicig", "CartViewController.subscript.getter"),
    ("$s5MyApp4CartVyAA4ItemVSicis", "Cart.subscript.setter"),
    ("$s5MyApp6MatrixVySdSi_SitciM", "Matrix.subscript.modify"),
    ("$s5MyApp5StackVyS2icigZ", "static Stack.subscript.getter"),
    ("$s5MyApp18CartViewControllerC8checkoutyyFSSAA4ItemVXEfU_", "closure #1 in CartViewController.checkout()"),
    ("$s5MyApp18CartViewControllerC8checkoutyyFSbSS_SStXEfU0_", "closure #2 in CartViewController.checkout()"),
    ("$s5MyApp18CartViewControllerC8checkoutyyFyycfU2_", "closure #4 in CartViewController.checkout()"),
    ("$s5MyApp4CartV5totalSdyFS2d_AA4ItemVtXEfU_", "closure #1 in Cart.total()"),
    ("$s5MyApp4CartV3add4item8quantityyAA4ItemV_SitFSiyXEfu_", "implicit closure #1 in Cart.add(item:quantity:)"),
    ("$s5MyApp18CartViewControllerC5titleSSvgSSyXEfU_", "closure #1 in CartViewController.title.getter"),
    ("$s5MyApp18CartViewControllerC6onDoneyycvpfiyycfU_", "closure #1 in variable initialization expression of CartViewController.onDone"),
    ("$s5MyApp6LoaderCfdyycfU_", "closure #1 in Loader.deinit"),
    ("$s5MyApp6LoaderC4loadyyFyyYaKcfU_TY1_", "closure #1 in Loader.load()"),
    ("$s5MyApp6LoaderC14nestedClosuresSiyFS2icfU_S2icfU_", "closure #1 in closure #1 in Loader.nestedClosures()"),
    ("$s5MyApp11ContentViewV4bodyQrvgAA05TupleD0VyAA0D0PAAE7paddingyQrSdFQOyAA4TextV_Qo__AhAE5onTapyQryycFQOyAK_Qo_tGyXEfU_yycfU_", "closure #1 in closure #1 in ContentView.body.getter"),
    ("$s5MyApp18CartViewControllerC8checkoutyyFyycfU1_TA", "partial apply for closure #3 in CartViewController.checkout()"),
    ("$s5MyApp4CartV6remove_3allyAA4ItemV_SbtFSbAGXEfU_TA", "partial apply for closure #1 in Cart.remove(_:all:)"),
    ("$s5MyApp6LoaderC4loadyyFyyYaKcfU_TATQ0_", "partial apply for closure #1 in Loader.load()"),
    ("$s5MyApp6LoaderC4loadyyFyyYaKcfU_TA.12", "partial apply for closure #1 in Loader.load()"),
    ("$s5MyApp18CartViewControllerC6nestedSiyF6helperL_1xS2i_tF", "helper #1 (x:) in CartViewController.nested()"),
    ("$s5MyApp18CartViewControllerC6nestedSiyF5LocalL_V3runSiyF", "run() in Local #1 in CartViewController.nested()"),
    ("$s5MyApp18CartViewControllerC6nestedSiyF5LocalL_VAFycfC", "init() in Local #1 in CartViewController.nested()"),
    ("$s5MyApp18CartViewControllerC6nestedSiyF8LocalBoxL_C5valueSivg", "value.getter in LocalBox #1 in CartViewController.nested()"),
    ("$s5MyApp18CartViewControllerC6nestedSiyF8LocalBoxL_CfD", "__deallocating_deinit in LocalBox #1 in CartViewController.nested()"),
    ("$s5MyApp6LoaderC14nestedClosuresSiyFS2icfU_S2icfU_5localL_yS2iF", "local #1 (_:) in closure #1 in closure #1 in Loader.nestedClosures()"),
    ("$s5MyApp6Store2C4test5valueSiAA10Published2VySiG_tF6$valueL_AHvg", "getter of $value #1 in Store2.test(value:)"),
    ("$s5MyApp18CartViewControllerC6secret33_F95563869034D81C4E169CAB9B06CBBFLLSiyF", "CartViewController.secret()"),
    ("$s5MyApp18CartViewControllerC11filePrivate33_F95563869034D81C4E169CAB9B06CBBFLLSiyF", "CartViewController.filePrivate()"),
    ("$s5MyApp18CartViewControllerC5applyyxxlF", "CartViewController.apply<A>(_:)"),
    ("$s5MyApp18CartViewControllerC4find_2inSiSgx_SayxGtSQRzlF", "CartViewController.find<A>(_:in:)"),
    ("$s5MyApp18CartViewControllerC4pairyx_q_tx_q_tSHRzr0_lF", "CartViewController.pair<A, B>(_:_:)"),
    ("$s5MyApp3BoxC3mapyACyqd__Gqd__xXElF", "Box.map<A>(_:)"),
    ("$s5MyApp7genericy7ElementQzSgxSlRzSQADRQlF", "generic<A>(_:)"),
    ("$s5MyApp7useSelfyxxRlzClF", "useSelf<A>(_:)"),
    ("$s5MyApp11ViewBuilderO10buildBlockyAA05TupleC0Vyx_q_tGx_q_tAA0C0RzAaHR_r0_lFZ", "static ViewBuilder.buildBlock<A, B>(_:_:)"),
    ("$ss13withTaskGroup2of9returning9isolation4bodyq_xm_q_mScA_pSgYiq_ScGyxGzYaXEtYas8SendableRzr0_lF", "withTaskGroup<A, B>(of:returning:isolation:body:)"),
    ("$s5MyApp3BoxCAASQRzlE7isEqual2toSbx_tF", "Box<A>.isEqual(to:)"),
    ("$sSa5MyAppSiRszlE3sumSiyF", "Array<A>.sum()"),
    ("$sSa5MyAppSiRszlE3sumSiyFS2i_Sitcfu_", "implicit closure #1 in Array<A>.sum()"),
    ("$sSD5MyAppSSRszrlE5value3forq_SgSS_tF", "Dictionary<>.value(for:)"),
    ("$sSq5MyAppSlRzlE12isNilOrEmptySbvg", "Optional<A>.isNilOrEmpty.getter"),
    ("$sSi5MyAppE5timesyyyyXEF", "Int.times(_:)"),
    ("$s5MyApp4ViewPAAE7paddingyQrSdF", "View.padding(_:)"),
    ("$s5MyApp10RepositoryPAAE10fetchFirst5ModelQzSgyYaKFTY1_", "Repository.fetchFirst()"),
    ("$sSa6appendyyxnFSi_Tg5", "specialized Array.append(_:)"),
    ("$sSa5countSivgSS_Tg5", "specialized Array.count.getter"),
    ("$sSa6remove2atxSi_tFSnySiG_Tgq5", "specialized Array.remove(at:)"),
    ("$s5MyApp18CartViewControllerC4cart5ownerAcA0C0V_AA04BasedE0CtcfcTf4ngn_n", "specialized CartViewController.init(cart:owner:)"),
    ("$s5MyApp7useSelfyxxRlzClFTf4n_g", "specialized useSelf<A>(_:)"),
    ("$sSTsE6sorted2bySay7ElementQzGSbAD_ADtKXE_tKFSaySSG_Tg555$s5MyApp18CartViewControllerC8checkoutyyFSbSS_SStXEfU0_Tf1cn_n", "specialized Sequence.sorted(by:)"),
    ("$sSr15_stableSortImpl2byySbx_xtKXE_tKFySryxGz_SiztKXEfU_SS_Tg555$s5MyApp18CartViewControllerC8checkoutyyFSbSS_SStXEfU0_Tf1nnncn_n", "specialized closure #1 in UnsafeMutableBufferPointer._stableSortImpl(by:)"),
    ("$sSasSQRzlE2eeoiySbSayxG_ABtFZ5MyApp4ItemV_Tt1g5", "specialized static Array<A>.== infix(_:_:)"),
    ("$sSD17dictionaryLiteralSDyxq_Gx_q_td_tcfCSS_SiTt0g5Tf4g_n", "specialized Dictionary.init(dictionaryLiteral:)"),
    ("$sSa034_makeUniqueAndReserveCapacityIfNotB0yyFyXl_Ts5", "specialized Array._makeUniqueAndReserveCapacityIfNotUnique()"),
    ("$s5MyApp7ProfileV2eeoiySbAC_ACtFZTf4nnd_n", "specialized static Profile.== infix(_:_:)"),
    ("$s5MyApp5OuterV5innerAC5InnerVyx_SiGSgvpfiTm", "variable initialization expression of Outer.inner"),
    ("$s5MyApp4ItemVwCPTm", "initializeBufferWithCopyOfBuffer for Item"),
    ("$s5MyApp18CartViewControllerCAA0C8DelegateA2aDP13cartDidChangeyyAA0C0VFTW", "protocol witness for CartDelegate.cartDidChange(_:) in conformance CartViewController"),
    ("$s5MyApp4ItemVSQAASQ2eeoiySbx_xtFZTW", "protocol witness for static Equatable.== infix(_:_:) in conformance Item"),
    ("$s5MyApp4ItemVSHAASH4hash4intoys6HasherVz_tFTW", "protocol witness for Hashable.hash(into:) in conformance Item"),
    ("$s5MyApp3BoxCyxGs23CustomStringConvertibleAAsAEP11descriptionSSvgTW", "protocol witness for CustomStringConvertible.description.getter in conformance Box<A>"),
    ("$s5MyApp4BankCScAAAScA15unownedExecutorScevgTW", "protocol witness for Actor.unownedExecutor.getter in conformance Bank"),
    ("$s5MyApp11ContentViewVAA0D0A2aDP4body4BodyQzvgTW", "protocol witness for View.body.getter in conformance ContentView"),
    ("$s5MyApp17ProfileRepositoryCAA0D0A2aDP8fetchAllSay5ModelQzGyYaKFTWTQ0_", "protocol witness for Repository.fetchAll() in conformance ProfileRepository"),
    ("$sSQ2eeoiySbx_xtFZTj", "dispatch thunk of static Equatable.== infix(_:_:)"),
    ("$sSl5countSivgTj", "dispatch thunk of Collection.count.getter"),
    ("$s5MyApp6AnimalC5speakSSyFTj", "dispatch thunk of Animal.speak()"),
    ("$s5MyApp7CounterC5valueSivMTj", "dispatch thunk of Counter.value.modify"),
    ("$s5MyApp18CartViewControllerC3log_9separatoryypd_SStFfA0_", "default argument 1 of CartViewController.log(_:separator:)"),
    ("$s5MyApp8defaults1a1b1cS2i_SSSaySiGtFfA_", "default argument 0 of defaults(a:b:c:)"),
    ("$s5MyApp18CartViewControllerC4cartAA0C0Vvpfi", "variable initialization expression of CartViewController.cart"),
    ("$s5MyApp8SettingsV6volumeSivpfP", "property wrapper backing initializer of Settings.volume"),
    ("$s5MyApp6Store2C4test5valueSiAA10Published2VySiG_tFAEL_SivpfW", "property wrapper init from projected value of value #1 in Store2.test(value:)"),
    ("$s5MyApp4CartV6shared_WZ", "one-time initialization function for shared"),
    ("$s5MyApp10globalName_WZ", "one-time initialization function for globalName"),
    ("$s5MyApp18CartViewControllerCMa", "type metadata accessor for CartViewController"),
    ("$s5MyApp18CartViewControllerC6nestedSiyF5LocalL_VMa", "type metadata accessor for Local #1 in CartViewController.nested()"),
    ("$sScMMa", "type metadata accessor for MainActor"),
    ("$s5MyApp3BoxCMr", "type metadata completion function for Box"),
    ("$s5MyApp5OuterVMi", "type metadata instantiation function for Outer"),
    ("$s5MyApp6AnimalCMu", "method lookup function for Animal"),
    ("$s5MyApp4CartVwxx", "destroy for Cart"),
    ("$s5MyApp12PaymentStateOwcp", "initializeWithCopy for PaymentState"),
    ("$s5MyApp12PaymentStateOwug", "getEnumTag for PaymentState"),
    ("$s5MyApp5OuterV5InnerVwtk", "initializeWithTake for Outer.Inner"),
    ("$s5MyApp12PaymentStateOWOy", "outlined copy of PaymentState"),
    ("$s5MyApp12PaymentStateOWOe", "outlined consume of PaymentState"),
    ("$s5MyApp12CartDelegate_pSgWOh", "outlined destroy of CartDelegate?"),
    ("$s5MyApp12CartDelegate_pSgXwWOh", "outlined destroy of weak CartDelegate?"),
    ("$sSay5MyApp4ItemVGWOh", "outlined destroy of [Item]"),
    ("$sSaySaySiGGWOh", "outlined destroy of [[Int]]"),
    ("$sSDySSSays5UInt8VGGWOh", "outlined destroy of [String : [UInt8]]"),
    ("$sSaySSGSg_ABtWOh", "outlined destroy of ([String]?, [String]?)"),
    ("$sSS_yptWOcTm", "outlined init with copy of (String, Any)"),
    ("$s5MyApp5OuterV5InnerVyx_SiGSglWOb", "outlined init with take of Outer<A>.Inner<Int>?"),
    ("$s5MyApp5StackVySiGWOh", "outlined destroy of Stack<Int>"),
    ("$sxSgSlRzlWOh", "outlined destroy of A?"),
    ("$sSay5MyApp4ItemVGSayxGSTsWl", "lazy protocol witness table accessor for type [Item] and conformance [A]"),
    ("$s5MyApp4ItemVACSQAAWl", "lazy protocol witness table accessor for type Item and conformance Item"),
    ("$s5MyApp9DirectionOSHAASQWb", "base witness table accessor for Equatable in Direction"),
    ("$s5MyApp4BankC7balanceSivpACTK", "key path getter for Bank.balance : Bank"),
    ("$s5MyApp3BoxC5valuexvplACyxGTk", "key path setter for Box.value : <A>Box<A>"),
];

const SUBSTITUTIONS: &[(&str, &str)] = &[
    ("$s5MyApp18CartViewControllerC4cart5ownerAcA0C0V_AA04BasedE0CtcfC", "CartViewController.__allocating_init(cart:owner:)"),
    ("$s5MyApp18CartViewControllerCAA0C8DelegateA2aDP4cart_6didAdd8quantityyAA0C0V_AA4ItemVSitFTW", "protocol witness for CartDelegate.cart(_:didAdd:quantity:) in conformance CartViewController"),
    ("$s5MyApp4CartV5totalSdyFS2d_AA4ItemVtXEfU_", "closure #1 in Cart.total()"),
    ("$sSS21_builtinStringLiteral17utf8CodeUnitCount7isASCIISSBp_BwBi1_tcfC", "String.init(_builtinStringLiteral:utf8CodeUnitCount:isASCII:)"),
    ("$ss27_stringCompareWithSmolCheck__9expectingSbs11_StringGutsV_ADs01_G16ComparisonResultOtF", "_stringCompareWithSmolCheck(_:_:expecting:)"),
    ("$ss22_ContiguousArrayBufferV20_consumeAndCreateNew14bufferIsUnique15minimumCapacity13growForAppendAByxGSb_SiSbtF5MyApp4ItemV_Tg5", "specialized _ContiguousArrayBuffer._consumeAndCreateNew(bufferIsUnique:minimumCapacity:growForAppend:)"),
    ("$sSksSx5IndexRpzSnyABG7IndicesRtzSiAA_6StrideRTzrlE7indicesACvg", "RandomAccessCollection<>.indices.getter"),
];

const NOT_READ: &[(&str, &str)] = &[
    ("_T04main1_yyF", "Swift 4"),
    ("_T03abc6testitySiFTm", "Swift 4"),
    ("_TFC3foo3bar3basfT3zimCS_3zim_T_", "Swift 3"),
    ("_TtSi", "Swift 3 type"),
    ("$s5MyApp003BJgopyS2dF", "punycode"),
    (
        "_$s15raw_identifiers0020foospace_liaADEDGcjayyF",
        "punycode",
    ),
    ("_$sBAIgHgIL_BAIegHgIL_TR", "reabstraction thunk"),
    ("$sSiIgd_SiIegr_TR", "reabstraction thunk"),
    (
        "$sSiIgd_SiIegr_TRTA",
        "partial apply of a reabstraction thunk",
    ),
    (
        "$sSiIegy_SgWOh",
        "an outlined destroy of a SIL function type",
    ),
    ("$s5MyApp4CartVN", "type metadata"),
    ("$s5MyApp4CartVMn", "nominal type descriptor"),
    (
        "$s5MyApp18CartViewControllerC11viewDidLoadyyFTq",
        "method descriptor",
    ),
    ("$s5MyApp4CartVWV", "value witness table"),
    ("$s5MyApp6SquareVAA5ShapeAAWP", "protocol witness table"),
    ("$s5MyApp4CartV6shared_Wz", "one-time initialization token"),
    (
        "$s5MyApp18CartViewControllerC5fetch2idS2i_tYaKFTu",
        "async function pointer",
    ),
    ("$s5MyApp4ItemVSHAAMc", "protocol conformance descriptor"),
    ("$s5MyApp7callAllSiyFTv_", "outlined variable"),
    ("$s5MyApp12CartDelegateP", "a protocol"),
    ("$sSiD", "a type mangling"),
    ("$s2hi1SV1iSivx", "yielding_mutate, modify2 in 6.3"),
    ("$s2hi1SV1iSivy", "yielding_borrow, read2 in 6.3"),
    ("$s4mainyycfU_", "a closure in a module: \"closure #1 in \""),
    ("$s4main3FooVZ", "\"static Foo\""),
    ("$s4main3fooyyF3bar", "\"foo()bar\""),
    ("$s4main3fooyyFS", "\"foo()String\""),
    ("$sS", "\"String\", from a read past the end"),
    ("$sTJSdSSSpSrSUSP", "autodiff thunk"),
    ("$SSSTf0p", "a specialization parameter at the end"),
    (
        "_$S3foo6jestityyyyc_yyctF1l1bTf3pfp",
        "a specialization parameter at the end",
    ),
    ("$s4main3fooySiF", "a parameter with no label list"),
    (
        "$s4main7handlerySicvg",
        "a function-typed variable with no label list",
    ),
];

const TRUNCATED_OR_CORRUPTED: &[&str] = &[
    "$s",
    "_$s",
    "$S",
    "$s5MyApp",
    "$s5MyApp18CartViewController",
    "$s5MyApp18CartViewControllerC",
    "$s5MyApp18CartViewControllerC8checkout",
    "$s5MyApp18CartViewControllerC8checkoutyy",
    "$s5MyApp18CartViewControllerC8checkoutyyFT",
    "$s5MyApp18CartViewControllerC8checkoutyyFTA_",
    "$s5MyApp18CartViewControllerX8checkoutyyF",
    "$s5MyApp99CartViewControllerC8checkoutyyF",
    "$s5MyApp18CartViewControllerC8checkoutyyFyyF",
    "$s5MyApp18CartViewControllerCAA8checkoutyyF",
    "$s5MyApp18CartViewControllerCAZ8checkoutyyF",
    "$s5MyApp18CartViewControllerCA99_8checkoutyyF",
    "$s5MyApp18CartViewControllerC0Z8checkoutyyF",
    "$s5MyApp4CartV3add4item8quantityyAA4ItemV_SiF",
    "$s5MyApp4CartV3add4item8quantityyAA4ItemV_SitFfU",
    "$s5MyApp4CartV3add4item8quantityyAA4ItemV_SitFTg",
    "$s5MyApp4CartV3add4item8quantityyAA4ItemV_SitFTf4",
    "$sSa6appendyyxnFSi_Tg",
    "$sSaySiG",
    "$sS999i",
    "$sSi9999999999999999999_",
    "$s5MyApp4CartVyAA4ItemVSiciq",
];

fn expect_readable(name: Option<String>) {
    if let Some(name) = name {
        assert!(!name.is_empty());
        assert_eq!(name.trim(), name);
    }
}

#[test]
fn every_simplified_mangling_reads_as_swift_demangle_prints_it() {
    for (mangled, expected) in SIMPLIFIED_MANGLINGS {
        assert_eq!(
            demangle_swift_symbol(mangled).as_deref(),
            Some(*expected),
            "{mangled}"
        );
    }
}

#[test]
fn every_mangling_reads_as_swift_demangle_prints_it() {
    for (mangled, expected) in MANGLINGS {
        assert_eq!(
            demangle_swift_symbol(mangled).as_deref(),
            Some(*expected),
            "{mangled}"
        );
    }
}

#[test]
fn app_code_reads_as_swift_demangle_prints_it() {
    for (mangled, expected) in APP_CODE {
        assert_eq!(
            demangle_swift_symbol(mangled).as_deref(),
            Some(*expected),
            "{mangled}"
        );
    }
    assert_eq!(
        demangle_swift_symbol("$s5MyApp18CartViewControllerC8checkoutyyF").as_deref(),
        Some("CartViewController.checkout()")
    );
}

#[test]
fn word_substitutions_and_substitutions_read_as_swift_demangle_prints_them() {
    for (mangled, expected) in SUBSTITUTIONS {
        assert_eq!(
            demangle_swift_symbol(mangled).as_deref(),
            Some(*expected),
            "{mangled}"
        );
    }
}

const BODY: &str = "5MyApp18CartViewControllerC8checkoutyyF";

#[test]
fn the_four_mangling_prefixes_are_read_and_no_other() {
    for prefix in ["$s", "_$s", "$S", "_$S"] {
        assert_eq!(
            demangle_swift_symbol(&format!("{prefix}{BODY}")).as_deref(),
            Some("CartViewController.checkout()")
        );
    }
    for prefix in ["s", "$e", "_$e", "__$s", "$$s", "_T0", "@__swiftmacro_"] {
        assert_eq!(
            demangle_swift_symbol(&format!("{prefix}{BODY}")),
            None,
            "{prefix}"
        );
    }
    assert_eq!(
        demangle_swift_symbol(&format!("  $s{BODY}\n")).as_deref(),
        Some("CartViewController.checkout()")
    );
}

#[test]
fn what_the_port_does_not_read_reads_as_none() {
    for (mangled, why) in NOT_READ {
        assert_eq!(demangle_swift_symbol(mangled), None, "{mangled} ({why})");
    }
    for mangled in TRUNCATED_OR_CORRUPTED {
        assert_eq!(demangle_swift_symbol(mangled), None, "{mangled}");
    }
    for name in [
        "main",
        "-[CartViewController checkout]",
        "+[NSObject load]",
        "_ZN5MyApp4Cart8checkoutEv",
        "__swift_destroy_boxed_opaque_existential_1",
        "objc_msgSend",
        "",
        "   ",
    ] {
        assert_eq!(demangle_swift_symbol(name), None, "{name:?}");
    }
    for character in [" ", "\n", "\t", "\u{0}", "\u{e9}", "-", "@", "/"] {
        assert_eq!(
            demangle_swift_symbol(&format!("$s5MyApp{character}{BODY}")),
            None,
            "{character:?}"
        );
    }
}

#[test]
fn an_absurdly_long_name_is_shown_as_it_is() {
    assert_eq!(
        demangle_swift_symbol(&format!("$s{}", "5MyApp".repeat(2000))),
        None
    );
    assert_eq!(
        demangle_swift_symbol(&format!("$s{}", "A".repeat(5000))),
        None
    );
}

#[test]
fn a_long_name_under_the_limit_still_reads() {
    let name = "N".repeat(3000);
    let mangled = format!("$s5MyApp{}{name}C8checkoutyyF", name.len());
    assert!(mangled.len() < 4096);
    assert_eq!(
        demangle_swift_symbol(&mangled),
        Some(format!("{name}.checkout()"))
    );
}

#[test]
fn a_word_repeated_into_a_long_identifier_still_reads() {
    // 101 references to the 26-letter word, closed by "0", make a 2,626-letter class name.
    let word = "Abcdefghijklmnopqrstuvwxyz";
    let mangled = format!("$s26{word}0{}A0C8checkoutyyF", "a".repeat(100));
    assert_eq!(
        demangle_swift_symbol(&mangled),
        Some(format!("{}.checkout()", word.repeat(101)))
    );
}

/// Each level an optional pair of the level before, the second half by substitution: the
/// printed name doubles with every level.
fn doubling(levels: u8) -> String {
    let mut mangled = String::from("$s5MyApp4CartV");
    for index in 2..2 + levels {
        mangled.push_str(&format!("_A{}tSg", char::from(b'A' + index)));
    }
    format!("{mangled}WOh")
}

#[test]
fn a_name_that_doubles_reads_in_full_while_it_is_short() {
    assert_eq!(
        demangle_swift_symbol(&doubling(1)).as_deref(),
        Some("outlined destroy of (Cart, Cart)?")
    );
    assert_eq!(
        demangle_swift_symbol(&doubling(3)).as_deref(),
        Some("outlined destroy of (((Cart, Cart)?, (Cart, Cart)?)?, ((Cart, Cart)?, (Cart, Cart)?)?)?")
    );
}

#[test]
fn manglings_that_make_work_grow_fast_are_shown_as_they_are() {
    let growing = [
        // 2^23 copies of "Cart", from 152 characters.
        doubling(23),
        // Repeat counts on substitutions and standard types.
        format!("$s5MyApp4CartV{}", "A2048_".repeat(600)),
        format!("$s{}", "S2048i".repeat(600)),
        // An identifier of 301 references to a 26-letter word: 7,826 letters.
        format!(
            "$s26Abcdefghijklmnopqrstuvwxyz0{}A0C8checkoutyyF",
            "a".repeat(300)
        ),
        // Arrays nested 900 deep.
        format!("$s{}Si{}WOh", "Say".repeat(900), "G".repeat(900)),
        // Types left on the stack.
        format!("$s5MyApp3BoxC{}WOh", "ACyACyxGG".repeat(400)),
        format!("$s{}WOh", "Si_SStSg".repeat(500)),
    ];
    let started = std::time::Instant::now();
    for mangled in &growing {
        assert_eq!(demangle_swift_symbol(mangled), None);
    }
    // Bounded work: a debug build on a busy machine still ends in seconds.
    assert!(started.elapsed() < std::time::Duration::from_secs(60));
}

/// A small seeded generator, so a failure can be replayed.
struct SeededRandom(u64);

impl SeededRandom {
    fn below(&mut self, bound: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        if bound == 0 {
            0
        } else {
            usize::try_from(self.0 % u64::try_from(bound).unwrap_or(1)).unwrap_or(0)
        }
    }
}

fn seeds() -> Vec<&'static str> {
    SIMPLIFIED_MANGLINGS
        .iter()
        .chain(MANGLINGS)
        .chain(APP_CODE)
        .chain(SUBSTITUTIONS)
        .map(|(mangled, _)| *mangled)
        .collect()
}

#[test]
fn every_prefix_of_every_real_symbol_reads_as_a_name_or_none() {
    for symbol in seeds() {
        for length in 0..=symbol.len() {
            expect_readable(demangle_swift_symbol(&symbol[..length]));
        }
    }
}

#[test]
fn real_symbols_with_one_character_changed_dropped_or_doubled_read_as_a_name_or_none() {
    let mut random = SeededRandom(9922);
    let alphabet = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789_$.";
    for symbol in seeds() {
        let bytes = symbol.as_bytes();
        for _ in 0..40 {
            let at = random.below(bytes.len());
            let character = alphabet[random.below(alphabet.len())];
            let mut changed = bytes.to_vec();
            changed[at] = character;
            let mut dropped = bytes.to_vec();
            dropped.remove(at);
            let mut doubled = bytes[..at].to_vec();
            doubled.extend_from_slice(&bytes[at.saturating_sub(1)..]);
            for variant in [changed, dropped, doubled] {
                expect_readable(demangle_swift_symbol(&String::from_utf8_lossy(&variant)));
            }
        }
    }
}

#[test]
fn random_manglings_and_random_text_read_as_a_name_or_none() {
    let mut random = SeededRandom(9925);
    let mangling = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789_$.yyAAS_";
    for _ in 0..4000 {
        let length = random.below(80);
        let body: String = (0..length)
            .map(|_| char::from(mangling[random.below(mangling.len())]))
            .collect();
        let text: String = (0..length)
            .filter_map(|_| char::from_u32(u32::try_from(random.below(0x3000)).unwrap_or(0)))
            .collect();
        expect_readable(demangle_swift_symbol(&format!("$s{body}")));
        expect_readable(demangle_swift_symbol(&format!("_$S{body}")));
        expect_readable(demangle_swift_symbol(&text));
        assert!(!to_apple_symbol_display_name(&format!("$s{body}")).is_empty());
    }
}

#[test]
fn real_symbols_spliced_together_read_as_a_name_or_none() {
    let mut random = SeededRandom(2026);
    let seeds = seeds();
    for _ in 0..3000 {
        let first = seeds[random.below(seeds.len())];
        let second = seeds[random.below(seeds.len())];
        let spliced = format!(
            "{}{}",
            &first[..random.below(first.len())],
            &second[random.below(second.len())..]
        );
        expect_readable(demangle_swift_symbol(&spliced));
    }
}

#[test]
fn a_swift_name_is_displayed_demangled() {
    assert_eq!(
        to_apple_symbol_display_name("$s5MyApp18CartViewControllerC8checkoutyyF"),
        "CartViewController.checkout()"
    );
    assert_eq!(
        to_apple_symbol_display_name("_$s5MyApp18CartViewControllerC8checkoutyyF"),
        "CartViewController.checkout()"
    );
    assert_eq!(
        to_apple_symbol_display_name("  $s5MyApp18CartViewControllerC8checkoutyyFSSAA4ItemVXEfU_ "),
        "closure #1 in CartViewController.checkout()"
    );
}

#[test]
fn objective_c_c_and_c_plus_plus_names_are_displayed_as_given() {
    for name in [
        "-[CartViewController checkout]",
        "+[NSObject load]",
        "-[UIApplication sendAction:to:from:forEvent:]",
        "main",
        "objc_msgSend",
        "_dispatch_call_block_and_release",
        "_ZN5MyApp4Cart8checkoutEv",
        "__ZNSt3__16vectorIiNS_9allocatorIiEEE9push_backERKi",
        "$s5MyApp003BJgopyS2dF",
        "$sSiIgd_SiIegr_TR",
        "_T04main1_yyF",
    ] {
        assert_eq!(to_apple_symbol_display_name(name), name);
    }
}

#[test]
fn a_display_name_is_trimmed_and_never_empty_for_a_non_empty_name() {
    assert_eq!(to_apple_symbol_display_name("  main\n"), "main");
    assert_eq!(to_apple_symbol_display_name(" -[A b] "), "-[A b]");
    assert_eq!(to_apple_symbol_display_name(""), "");
    assert_eq!(to_apple_symbol_display_name("   "), "   ");
    for (name, _) in APP_CODE.iter().chain(NOT_READ) {
        assert!(!to_apple_symbol_display_name(name).is_empty(), "{name}");
    }
}

#[test]
fn a_deep_mangling_is_read_on_a_small_stack_as_on_any() {
    // The printer follows a tree up to 768 levels deep, as Node's did, and a build without
    // optimizations takes more stack for that than a thread has. A deep tree is printed on a
    // thread of its own: no symbol's depth overflows the stack it is read on, here a quarter of
    // a MiB, and a deep one still reads.
    let read = std::thread::Builder::new()
        .stack_size(256 * 1024)
        .spawn(|| {
            [
                demangle_swift_symbol(&format!("$s{}Si{}WOh", "Say".repeat(900), "G".repeat(900))),
                demangle_swift_symbol(&format!("$s{}Si{}WOh", "Say".repeat(300), "G".repeat(300))),
                demangle_swift_symbol(&format!("$s4main3fooyyF{}", "yycfU_".repeat(100))),
                demangle_swift_symbol(&format!("$s4main3fooyyF{}", "yycfU_".repeat(3))),
            ]
        })
        .map_err(|err| err.to_string())
        .and_then(|thread| {
            thread
                .join()
                .map_err(|_| "the demangler stopped".to_string())
        });
    assert_eq!(
        read,
        Ok([
            None,
            Some(format!(
                "outlined destroy of {}Int{}",
                "[".repeat(300),
                "]".repeat(300)
            )),
            Some(format!("{}foo()", "closure #1 in ".repeat(100))),
            Some("closure #1 in closure #1 in closure #1 in foo()".to_string()),
        ])
    );
}
